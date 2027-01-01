//! The one browser process on the profile folder.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::discover::{Browser, SystemFinder};

/// How long a fresh launch is watched for handing off to a browser that already runs the profile.
const SETTLE: Duration = Duration::from_millis(1500);

/// Why an operation was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "no Chromium-based browser is installed: install Google Chrome, Chromium, Microsoft Edge or Brave"
    )]
    NotInstalled,
    #[error("the browser could not be started: {0}")]
    Launch(#[source] std::io::Error),
    #[error("the browser is running on this profile: quit it, then try again")]
    Running,
    #[error(
        "the browser is open for signing in: quit it (⌘Q on a Mac) when you are done, then try again"
    )]
    SigningIn,
    #[error("the profile folder {0:?} cannot be cleared: {1}")]
    Unsafe(PathBuf, &'static str),
    #[error("the profile could not be cleared: {0}")]
    Clear(#[source] std::io::Error),
    #[error("the profile folder {0:?} was not removed: {1}")]
    NotAProfile(PathBuf, &'static str),
}

/// What launching a browser needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchArgs {
    pub browser: Browser,
    pub args: Vec<String>,
}

/// Why the browser on the profile is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// For the user to sign in: a plain browser with no remote debugging. A human check such as
    /// Cloudflare's loops forever while a debugging port is open (found signing in to claude.ai),
    /// so a sign-in window never has one.
    SignIn,
    /// For agents: the same profile with a debugging port Chrome picks and writes to
    /// `<profile>/DevToolsActivePort`.
    Agents,
}

/// The command line for `browser` on `profile`: headed, no first-run or default-browser prompts, and
/// only for [`Mode::Agents`] a debugging port and drawing covered windows. No stealth flags and no
/// user-agent change.
#[must_use]
pub fn launch_args(browser: &Browser, profile: &Path, mode: Mode) -> LaunchArgs {
    let mut args = vec![format!("--user-data-dir={}", profile.display())];
    if mode == Mode::Agents {
        args.push("--remote-debugging-port=0".to_owned());
        // Each agent tab is a window of its own, mostly behind other windows: keep drawing it.
        args.push("--disable-backgrounding-occluded-windows".to_owned());
    }
    args.push("--no-first-run".to_owned());
    args.push("--no-default-browser-check".to_owned());
    LaunchArgs {
        browser: browser.clone(),
        args,
    }
}

/// A browser process `otd` started.
pub trait Child: Send {
    /// Whether the process is still running. A process that has ended stays ended.
    fn is_running(&mut self) -> bool;
    /// Ask it to quit, so it saves its state, and wait a moment for it to end.
    fn stop(&mut self);
}

/// Starts a browser. Injected so tests never open one.
pub trait Launcher: Send + Sync {
    fn launch(&self, launch: &LaunchArgs) -> std::io::Result<Box<dyn Child>>;
}

/// Finds an installed browser.
pub trait Finder: Send + Sync {
    fn find(&self) -> Option<Browser>;
}

/// Starts the real browser, detached from the daemon's stdio.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemLauncher;

struct Process(std::process::Child);

/// How long a browser asked to quit gets before it is killed.
const STOP_WAIT: Duration = Duration::from_secs(5);

impl Child for Process {
    fn is_running(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }

    fn stop(&mut self) {
        // Asked, Chrome shuts down cleanly and writes its cookies.
        if ask_to_quit(self.0.id()) {
            let deadline = std::time::Instant::now() + STOP_WAIT;
            while self.is_running() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        if self.is_running() {
            #[cfg(windows)]
            ot_platform::process::kill_with_children(self.0.id());
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

/// Ask the browser `pid` to quit; whether it is worth waiting for.
#[cfg(unix)]
fn ask_to_quit(pid: u32) -> bool {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    i32::try_from(pid).is_ok_and(|pid| kill(Pid::from_raw(pid), Signal::SIGTERM).is_ok())
}

/// Ask the browser `pid` to quit, as closing its windows does; whether it is worth waiting for. One
/// without a window cannot be asked.
#[cfg(windows)]
fn ask_to_quit(pid: u32) -> bool {
    ot_platform::process::close_politely(pid)
}

#[cfg(not(any(unix, windows)))]
fn ask_to_quit(_pid: u32) -> bool {
    false
}

impl Launcher for SystemLauncher {
    fn launch(&self, launch: &LaunchArgs) -> std::io::Result<Box<dyn Child>> {
        let mut command = Command::new(&launch.browser.path);
        command
            .args(&launch.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // The user may be signing in in its window: like elsewhere, it outlives `otd`.
        #[cfg(windows)]
        let child = ot_platform::process::spawn_detached(&mut command)?;
        #[cfg(not(windows))]
        let child = command.spawn()?;
        Ok(Box::new(Process(child)))
    }
}

/// What opening the browser did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opened {
    /// A new browser process was started on the profile.
    Started,
    /// The profile's browser was already running: it was asked for a new window.
    NewWindow,
}

/// Where the browser stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// The browser that would be launched; none when no Chromium-family browser is installed.
    pub installed: Option<Browser>,
    /// A browser is running on the profile: one `otd` started, or one its profile lock names (a
    /// browser from before `otd` restarted).
    pub running: bool,
}

/// Owns the browser process for one profile. Cheap to clone.
#[derive(Clone)]
pub struct BrowserHost {
    finder: Arc<dyn Finder>,
    launcher: Arc<dyn Launcher>,
    settle: Duration,
    child: Arc<Mutex<Option<Tracked>>>,
}

/// The browser process `otd` started, why, and on which profile folder.
struct Tracked {
    child: Box<dyn Child>,
    mode: Mode,
    profile: PathBuf,
}

impl std::fmt::Debug for BrowserHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserHost").finish_non_exhaustive()
    }
}

impl BrowserHost {
    /// The real finder and launcher.
    #[must_use]
    pub fn system() -> Self {
        Self::new(Arc::new(SystemFinder::new()), Arc::new(SystemLauncher))
    }

    #[must_use]
    pub fn new(finder: Arc<dyn Finder>, launcher: Arc<dyn Launcher>) -> Self {
        Self {
            finder,
            launcher,
            settle: SETTLE,
            child: Arc::new(Mutex::new(None)),
        }
    }

    /// A host for another profile: the same finder, launcher and settle time, and no browser of its
    /// own yet. Chrome allows one process per `--user-data-dir`, so `otd` keeps one host per
    /// profile folder (plan 01a27bad-f70c), each launched on first use.
    #[must_use]
    pub fn for_another_profile(&self) -> Self {
        Self {
            finder: Arc::clone(&self.finder),
            launcher: Arc::clone(&self.launcher),
            settle: self.settle,
            child: Arc::new(Mutex::new(None)),
        }
    }

    /// How long a launch is watched for handing off to a browser already on the profile (tests: zero).
    #[must_use]
    pub const fn with_settle(mut self, settle: Duration) -> Self {
        self.settle = settle;
        self
    }

    fn child(&self) -> MutexGuard<'_, Option<Tracked>> {
        self.child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Stop the browser `otd` started when it runs on another folder than `profile`: one host runs
    /// one browser at a time, so moving to another profile quits the one before.
    fn leave_other(guard: &mut Option<Tracked>, profile: &Path) {
        if guard
            .as_ref()
            .is_some_and(|tracked| tracked.profile != profile)
            && let Some(mut tracked) = guard.take()
        {
            tracked.child.stop();
        }
    }

    /// How the browser `otd` started runs, if it still does; forgets one that has quit.
    fn running(guard: &mut Option<Tracked>) -> Option<Mode> {
        let mode = guard.as_mut().and_then(|tracked| {
            let mode = tracked.mode;
            tracked.child.is_running().then_some(mode)
        });
        if mode.is_none() {
            *guard = None;
        }
        mode
    }

    /// Whether a browser it could launch is installed. Never waits for a launch under way.
    #[must_use]
    pub fn installed(&self) -> bool {
        self.finder.find().is_some()
    }

    /// Whether [`Self::start_for_agents`] could give the profile a browser otd can drive: one is
    /// installed, and none runs on the profile without a debugging port (open for signing in).
    /// Starts nothing, but may wait for a launch under way: call it from a blocking task.
    #[must_use]
    pub fn drivable(&self, profile: &Path) -> bool {
        if !self.installed() {
            return false;
        }
        let mut guard = self.child();
        match Self::running(&mut guard) {
            Some(mode)
                if guard
                    .as_ref()
                    .is_some_and(|tracked| tracked.profile == profile) =>
            {
                mode == Mode::Agents
            }
            _ => !locked_by_live_browser(profile) || debugging_port(profile).is_some(),
        }
    }

    /// The installed browser and whether it runs. Never an error: no browser is a normal state.
    #[must_use]
    pub fn status(&self) -> Status {
        self.status_of(None)
    }

    /// [`Self::status`], also counting a browser the profile's lock names.
    #[must_use]
    pub fn status_of(&self, profile: Option<&Path>) -> Status {
        let tracked = {
            let mut guard = self.child();
            Self::running(&mut guard).is_some()
                && profile.is_none_or(|profile| {
                    guard
                        .as_ref()
                        .is_some_and(|tracked| tracked.profile == profile)
                })
        };
        Status {
            installed: self.finder.find(),
            running: tracked || profile.is_some_and(locked_by_live_browser),
        }
    }

    /// Open the profile in a visible window for the user to sign in: a plain browser, never one
    /// with a debugging port ([`Mode::SignIn`]). Blocks for up to the settle and stop times: call it
    /// from a blocking task.
    ///
    /// A sign-in browser already running gets a new window: a second launch on the same
    /// `--user-data-dir` hands off to it. A browser running for agents is asked to quit first, since
    /// Chrome cannot drop a debugging port from a running browser; agents' next call finds the
    /// profile open for signing in. A fresh launch that exits within the settle time handed off
    /// too, to a browser started before `otd` (so not remembered).
    pub fn open(&self, profile: &Path) -> Result<Opened, Error> {
        let browser = self.finder.find().ok_or(Error::NotInstalled)?;
        std::fs::create_dir_all(profile).map_err(Error::Launch)?;
        let mut guard = self.child();
        Self::leave_other(&mut guard, profile);
        match Self::running(&mut guard) {
            Some(Mode::SignIn) => {
                // The relaunch ends on its own once the running browser has the window.
                let launch = launch_args(&browser, profile, Mode::SignIn);
                self.launcher.launch(&launch).map_err(Error::Launch)?;
                return Ok(Opened::NewWindow);
            }
            Some(Mode::Agents) => {
                if let Some(mut tracked) = guard.take() {
                    tracked.child.stop();
                }
            }
            None => {}
        }
        self.start(&mut guard, &browser, profile, Mode::SignIn)
    }

    /// Make sure a browser with a debugging port runs on the profile, for agents. `true` when this
    /// call launched one, `false` when one was already running for agents or a browser from before
    /// `otd` restarted holds the profile (its port, if any, is in `DevToolsActivePort`). Refused
    /// while the profile is open for signing in. Blocks for up to the settle time.
    pub fn start_for_agents(&self, profile: &Path) -> Result<bool, Error> {
        let browser = self.finder.find().ok_or(Error::NotInstalled)?;
        std::fs::create_dir_all(profile).map_err(Error::Launch)?;
        let mut guard = self.child();
        Self::leave_other(&mut guard, profile);
        match Self::running(&mut guard) {
            Some(Mode::Agents) => return Ok(false),
            Some(Mode::SignIn) => return Err(Error::SigningIn),
            None => {}
        }
        if locked_by_live_browser(profile) {
            return Ok(false);
        }
        let opened = self.start(&mut guard, &browser, profile, Mode::Agents)?;
        Ok(opened == Opened::Started)
    }

    /// Launch the browser on the profile in `mode` and remember it, unless it handed off.
    fn start(
        &self,
        guard: &mut Option<Tracked>,
        browser: &Browser,
        profile: &Path,
        mode: Mode,
    ) -> Result<Opened, Error> {
        // Nothing of ours runs, so a port file here is left from a browser that has quit. It holds
        // a port number only, never profile data.
        let _ = std::fs::remove_file(profile.join("DevToolsActivePort"));
        let launch = launch_args(browser, profile, mode);
        let mut child = self.launcher.launch(&launch).map_err(Error::Launch)?;
        std::thread::sleep(self.settle);
        if child.is_running() {
            *guard = Some(Tracked {
                child,
                mode,
                profile: profile.to_path_buf(),
            });
            Ok(Opened::Started)
        } else {
            Ok(Opened::NewWindow)
        }
    }

    /// Delete everything in the profile folder, signing the user out of every site in it. Refused
    /// while the browser runs. The folder itself stays.
    pub fn clear_profile(&self, profile: &Path) -> Result<(), Error> {
        if self.status_of(Some(profile)).running {
            return Err(Error::Running);
        }
        if profile.parent().is_none() || !profile.is_absolute() {
            return Err(Error::Unsafe(
                profile.to_path_buf(),
                "it is not a folder inside another",
            ));
        }
        let entries = match std::fs::read_dir(profile) {
            Ok(entries) => entries,
            // Nothing there yet: nothing to clear.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(Error::Clear(err)),
        };
        for entry in entries {
            let path = entry.map_err(Error::Clear)?.path();
            let meta = std::fs::symlink_metadata(&path).map_err(Error::Clear)?;
            let removed = if meta.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            removed.map_err(Error::Clear)?;
        }
        Ok(())
    }

    /// Remove a profile's folder for good: the browser `otd` runs on it is asked to quit first (as
    /// [`Child::stop`] does), and one `otd` did not start (from before a restart) refuses it.
    /// Only a folder that is missing, empty or a browser's user data folder (it has `Local State`)
    /// is removed, so a folder override that points somewhere else is never wiped.
    pub fn remove_profile(&self, profile: &Path) -> Result<(), Error> {
        if profile.parent().is_none() || !profile.is_absolute() {
            return Err(Error::Unsafe(
                profile.to_path_buf(),
                "it is not a folder inside another",
            ));
        }
        {
            let mut guard = self.child();
            if guard
                .as_ref()
                .is_some_and(|tracked| tracked.profile == profile)
                && let Some(mut tracked) = guard.take()
            {
                tracked.child.stop();
            }
        }
        if locked_by_live_browser(profile) {
            return Err(Error::Running);
        }
        // Not kept open: Windows does not remove a folder that is being listed.
        let empty = match std::fs::read_dir(profile) {
            Ok(mut entries) => entries.next().is_none(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(Error::Clear(err)),
        };
        if !empty && !profile.join("Local State").is_file() {
            return Err(Error::NotAProfile(
                profile.to_path_buf(),
                "it does not look like a browser profile (no Local State)",
            ));
        }
        std::fs::remove_dir_all(profile).map_err(Error::Clear)
    }
}

/// Whether a live browser holds the profile: Chrome keeps a `SingletonLock` symlink in it naming
/// `<host>-<pid>` while it runs. A lock whose process is gone (a crash) does not count. On Windows
/// it holds a `lockfile` open instead.
#[must_use]
pub(crate) fn locked_by_live_browser(profile: &Path) -> bool {
    if cfg!(windows) {
        // There it is a file that nobody else can open for as long as the browser runs, and that
        // goes with it.
        let lock = std::fs::File::open(profile.join("lockfile"));
        return lock.is_err_and(|err| err.kind() != std::io::ErrorKind::NotFound);
    }
    let Ok(target) = std::fs::read_link(profile.join("SingletonLock")) else {
        return false;
    };
    let target = target.to_string_lossy();
    let Some(pid) = target
        .rsplit('-')
        .next()
        .and_then(|pid| pid.parse::<i32>().ok())
    else {
        return false;
    };
    process_alive(pid)
}

#[cfg(unix)]
fn process_alive(pid: i32) -> bool {
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    pid > 0 && matches!(kill(Pid::from_raw(pid), None), Ok(()) | Err(Errno::EPERM))
}

#[cfg(not(unix))]
fn process_alive(_pid: i32) -> bool {
    false
}

/// The port the profile's browser listens on for DevTools, from the `DevToolsActivePort` file Chrome
/// writes (`--remote-debugging-port=0`). `None` when the file is missing or unreadable.
#[must_use]
pub fn debugging_port(profile: &Path) -> Option<u16> {
    let text = std::fs::read_to_string(profile.join("DevToolsActivePort")).ok()?;
    text.lines().next()?.trim().parse().ok()
}

impl Default for BrowserHost {
    fn default() -> Self {
        Self::system()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    struct Fixed(Option<Browser>);

    impl Finder for Fixed {
        fn find(&self) -> Option<Browser> {
            self.0.clone()
        }
    }

    fn chrome() -> Browser {
        Browser {
            name: "Google Chrome".to_owned(),
            path: PathBuf::from("/fake/chrome"),
        }
    }

    /// A launcher that records launches; each child runs until `quit` is set or, for a
    /// hand-off, ends at once.
    #[derive(Default)]
    struct Fake {
        launches: Mutex<Vec<LaunchArgs>>,
        count: AtomicUsize,
        quit: Arc<AtomicBool>,
        /// The next launches end at once (they handed off).
        handoff: AtomicBool,
        fail: AtomicBool,
    }

    struct FakeChild {
        quit: Arc<AtomicBool>,
        ended: bool,
    }

    impl Child for FakeChild {
        fn is_running(&mut self) -> bool {
            !self.ended && !self.quit.load(Ordering::SeqCst)
        }

        fn stop(&mut self) {
            self.ended = true;
        }
    }

    impl Launcher for Arc<Fake> {
        fn launch(&self, launch: &LaunchArgs) -> std::io::Result<Box<dyn Child>> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(std::io::Error::other("exec failed"));
            }
            self.launches.lock().expect("lock").push(launch.clone());
            self.count.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(FakeChild {
                quit: Arc::clone(&self.quit),
                ended: self.handoff.load(Ordering::SeqCst),
            }))
        }
    }

    fn host(browser: Option<Browser>) -> (BrowserHost, Arc<Fake>) {
        let fake = Arc::new(Fake::default());
        let host = BrowserHost::new(Arc::new(Fixed(browser)), Arc::new(Arc::clone(&fake)))
            .with_settle(Duration::ZERO);
        (host, fake)
    }

    #[test]
    fn a_machine_with_no_browser_reports_it_and_refuses_to_open() {
        let (host, fake) = host(None);
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(
            host.status(),
            Status {
                installed: None,
                running: false
            }
        );
        assert!(matches!(host.open(dir.path()), Err(Error::NotInstalled)));
        assert_eq!(fake.count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn opening_launches_headed_on_the_profile_and_is_remembered() {
        let (host, fake) = host(Some(chrome()));
        let dir = tempfile::tempdir().expect("dir");
        let profile = dir.path().join("browser");
        assert_eq!(host.open(&profile).expect("open"), Opened::Started);
        assert!(profile.is_dir(), "the profile folder is created");
        assert!(host.status().running);
        let launches = fake.launches.lock().expect("lock");
        let args = &launches[0].args;
        assert_eq!(launches[0].browser, chrome());
        assert!(args.contains(&format!("--user-data-dir={}", profile.display())));
        assert!(
            !args.iter().any(|arg| arg.starts_with("--remote-debugging")),
            "a sign-in window never has a debugging port: {args:?}"
        );
        assert!(args.contains(&"--no-first-run".to_owned()));
        assert!(args.contains(&"--no-default-browser-check".to_owned()));
        assert!(
            !args.iter().any(|arg| arg.contains("headless")
                || arg.contains("user-agent")
                || arg.contains("AutomationControlled")),
            "no headless, stealth or user-agent flags: {args:?}"
        );
    }

    #[test]
    fn agents_get_a_debugging_port_and_signing_in_swaps_it_for_a_plain_browser() {
        let (host, fake) = host(Some(chrome()));
        let dir = tempfile::tempdir().expect("dir");
        let profile = dir.path().join("browser");
        std::fs::create_dir_all(&profile).expect("dir");
        std::fs::write(
            profile.join("DevToolsActivePort"),
            "1\n/devtools/browser/old\n",
        )
        .expect("stale port");

        assert!(host.start_for_agents(&profile).expect("agents"), "launched");
        assert!(
            !profile.join("DevToolsActivePort").exists(),
            "a stale port file is removed before a launch"
        );
        assert!(
            !host.start_for_agents(&profile).expect("again"),
            "the running one is reused"
        );
        {
            let launches = fake.launches.lock().expect("lock");
            assert_eq!(launches.len(), 1);
            for flag in [
                "--remote-debugging-port=0",
                "--disable-backgrounding-occluded-windows",
            ] {
                assert!(launches[0].args.contains(&flag.to_owned()), "{flag}");
            }
        }

        // Signing in stops the agents' browser and starts a plain one.
        assert_eq!(host.open(&profile).expect("open"), Opened::Started);
        {
            let launches = fake.launches.lock().expect("lock");
            assert_eq!(launches.len(), 2);
            assert!(
                !launches[1]
                    .args
                    .iter()
                    .any(|a| a.starts_with("--remote-debugging") || a.contains("occluded"))
            );
        }
        assert!(matches!(
            host.start_for_agents(&profile),
            Err(Error::SigningIn)
        ));

        // Once the user quits it, agents get theirs back.
        fake.quit.store(true, Ordering::SeqCst);
        assert!(!host.status().running);
        fake.quit.store(false, Ordering::SeqCst);
        assert!(host.start_for_agents(&profile).expect("agents again"));
    }

    #[test]
    fn opening_again_while_it_runs_asks_the_running_browser_for_a_window() {
        let (host, fake) = host(Some(chrome()));
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(host.open(dir.path()).expect("open"), Opened::Started);
        assert_eq!(host.open(dir.path()).expect("open"), Opened::NewWindow);
        assert_eq!(fake.count.load(Ordering::SeqCst), 2);
        // The relaunch is not remembered as the browser: quitting the first one ends it.
        fake.quit.store(true, Ordering::SeqCst);
        assert!(!host.status().running);
    }

    #[test]
    fn a_launch_that_hands_off_to_a_browser_from_before_the_daemon_is_a_new_window() {
        let (host, fake) = host(Some(chrome()));
        fake.handoff.store(true, Ordering::SeqCst);
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(host.open(dir.path()).expect("open"), Opened::NewWindow);
        assert!(!host.status().running);
    }

    #[test]
    fn a_launch_that_fails_is_an_error_naming_the_cause() {
        let (host, fake) = host(Some(chrome()));
        fake.fail.store(true, Ordering::SeqCst);
        let dir = tempfile::tempdir().expect("dir");
        let err = host.open(dir.path()).expect_err("fails");
        assert!(err.to_string().contains("exec failed"), "{err}");
    }

    #[test]
    fn clearing_is_refused_while_the_browser_runs_and_empties_the_folder_after() {
        let (host, fake) = host(Some(chrome()));
        let dir = tempfile::tempdir().expect("dir");
        let profile = dir.path().join("browser");
        host.open(&profile).expect("open");
        std::fs::create_dir_all(profile.join("Default/Cache")).expect("dirs");
        std::fs::write(profile.join("Default/Cache/a"), "x").expect("file");
        std::fs::write(profile.join("Local State"), "{}").expect("file");

        assert!(matches!(host.clear_profile(&profile), Err(Error::Running)));
        assert!(profile.join("Local State").exists());

        fake.quit.store(true, Ordering::SeqCst);
        host.clear_profile(&profile).expect("clear");
        assert!(profile.is_dir(), "the folder stays");
        assert_eq!(std::fs::read_dir(&profile).expect("read").count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_browser_from_before_the_daemon_holds_the_profile_through_its_lock() {
        let (host, _) = host(Some(chrome()));
        let dir = tempfile::tempdir().expect("dir");
        let profile = dir.path().join("browser");
        std::fs::create_dir_all(&profile).expect("dir");
        let lock = profile.join("SingletonLock");

        std::os::unix::fs::symlink(format!("mac-{}", std::process::id()), &lock).expect("lock");
        assert!(host.status_of(Some(&profile)).running);
        assert!(matches!(host.clear_profile(&profile), Err(Error::Running)));

        // A crash leaves the lock behind, naming a process that is gone.
        std::fs::remove_file(&lock).expect("unlock");
        std::os::unix::fs::symlink("mac-2147483646", &lock).expect("stale lock");
        assert!(!host.status_of(Some(&profile)).running);
        host.clear_profile(&profile).expect("clear");
    }

    #[test]
    fn clearing_a_profile_that_does_not_exist_is_fine_and_a_root_is_refused() {
        let (host, _) = host(Some(chrome()));
        let dir = tempfile::tempdir().expect("dir");
        host.clear_profile(&dir.path().join("none")).expect("none");
        assert!(matches!(
            host.clear_profile(Path::new("/")),
            Err(Error::Unsafe(..))
        ));
        assert!(matches!(
            host.clear_profile(Path::new("relative")),
            Err(Error::Unsafe(..))
        ));
    }

    #[test]
    fn removing_a_profile_quits_its_browser_then_deletes_the_folder() {
        let (host, fake) = host(Some(chrome()));
        let dir = tempfile::tempdir().expect("dir");
        let profile = dir.path().join("work");
        host.start_for_agents(&profile).expect("start");
        std::fs::write(profile.join("Local State"), "{}").expect("local state");
        assert!(host.status_of(Some(&profile)).running);

        host.remove_profile(&profile).expect("remove");
        assert!(!profile.exists());
        assert!(!host.status().running);
        assert_eq!(fake.count.load(Ordering::SeqCst), 1);
        // Already gone: nothing to do.
        host.remove_profile(&profile).expect("again");
    }

    #[test]
    fn a_folder_that_is_not_a_browser_profile_is_never_removed() {
        let (host, _) = host(Some(chrome()));
        let dir = tempfile::tempdir().expect("dir");
        let folder = dir.path().join("documents");
        std::fs::create_dir_all(&folder).expect("dir");
        std::fs::write(folder.join("notes.txt"), "keep").expect("write");
        assert!(matches!(
            host.remove_profile(&folder),
            Err(Error::NotAProfile(..))
        ));
        assert!(folder.join("notes.txt").exists());
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).expect("dir");
        host.remove_profile(&empty).expect("empty");
        assert!(!empty.exists());
        assert!(matches!(
            host.remove_profile(Path::new("/")),
            Err(Error::Unsafe(..))
        ));
    }

    #[test]
    fn moving_to_another_profile_quits_the_browser_on_the_first() {
        let (host, fake) = host(Some(chrome()));
        let dir = tempfile::tempdir().expect("dir");
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        assert!(host.start_for_agents(&first).expect("first"));
        assert!(host.status_of(Some(&first)).running);
        assert!(!host.status_of(Some(&second)).running);

        assert!(host.start_for_agents(&second).expect("second"));
        assert_eq!(fake.count.load(Ordering::SeqCst), 2);
        assert!(!host.status_of(Some(&first)).running);
        assert!(host.status_of(Some(&second)).running);
        // The first one's folder can be cleared now that nothing runs on it.
        host.clear_profile(&first).expect("clear");
    }

    #[test]
    fn the_debugging_port_is_the_first_line_of_the_active_port_file() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(debugging_port(dir.path()), None);
        std::fs::write(
            dir.path().join("DevToolsActivePort"),
            "9222\n/devtools/browser/abc\n",
        )
        .expect("write");
        assert_eq!(debugging_port(dir.path()), Some(9222));
    }
}
