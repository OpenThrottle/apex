//! macOS, ADR-12: the packaged app registers `otd` as a login-item agent with SMAppService, so it
//! starts at login and launchd restarts it after a crash (KeepAlive in the bundled plist, written by
//! `cargo xtask package-dioxus`). This replaces a daemon left over from an earlier build and keeps
//! at launchd until the daemon answers on its socket. It also re-points a stale MCP registration at
//! this app's `ot-mcp` (`ot mcp repair`).
//!
//! A port of the frozen SwiftUI app's `DaemonService.swift` and `DaemonStartLogic.swift` (OT plan
//! 1859ca43 explains the schedule). It runs on its own thread, so the window never waits on it.
//! Nothing happens outside a packaged bundle (`cargo run`, `dx serve`): there is no agent to register.

// The ServiceManagement calls and `getuid` are FFI; each `unsafe` block says why it is sound.
#![allow(unsafe_code)]

use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use objc2_foundation::NSString;
use objc2_service_management::{SMAppService, SMAppServiceStatus};

/// The plist in `Contents/Library/LaunchAgents/`.
const PLIST_NAME: &str = "ai.openthrottle.otd.plist";
/// Where the bundled `otd` was last registered from, so an update is noticed.
const STAMP_FILE: &str = ".openthrottle/apex/app-daemon-stamp";

/// Start the daemon (and repair the MCP registration) in the background, when this is a packaged
/// app. Returns at once.
pub(crate) fn start(home: &Path) {
    let Some(bundle) = packaged_bundle() else {
        return;
    };
    let home = home.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("daemon-agent".to_owned())
        .spawn(move || {
            repair_mcp(&bundle);
            Agent::new(&bundle, &home).run();
        });
    if let Err(err) = spawned {
        eprintln!("ot-app: could not start the daemon thread: {err}");
    }
}

/// The `.app` this executable runs from, when it carries the login-item plist.
fn packaged_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    // <bundle>/Contents/MacOS/<exe>
    let bundle = exe.parent()?.parent()?.parent()?.to_path_buf();
    bundle
        .join("Contents/Library/LaunchAgents")
        .join(PLIST_NAME)
        .is_file()
        .then_some(bundle)
}

/// `ot mcp repair`: re-point an MCP entry that names another copy of the app at this one's
/// `ot-mcp`. It never creates an entry or touches a customised one.
fn repair_mcp(bundle: &Path) {
    let ot = bundle.join("Contents/MacOS/ot");
    match Command::new(&ot)
        .args(["mcp", "repair"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
    {
        Ok(out) if out.status.success() => {}
        Ok(out) => eprintln!(
            "ot-app: ot mcp repair failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
        Err(err) => eprintln!("ot-app: could not run {}: {err}", ot.display()),
    }
}

struct Agent {
    service: objc2::rc::Retained<SMAppService>,
    socket: PathBuf,
    otd: PathBuf,
    stamp_file: PathBuf,
}

impl Agent {
    fn new(bundle: &Path, home: &Path) -> Self {
        let name = NSString::from_str(PLIST_NAME);
        // SAFETY: `agentServiceWithPlistName:` only reads the name; the plist is in this bundle.
        let service = unsafe { SMAppService::agentServiceWithPlistName(&name) };
        let socket = std::env::var_os("OTD_SOCKET")
            .map_or_else(|| home.join(".openthrottle/apex/otd.sock"), PathBuf::from);
        Self {
            service,
            socket,
            otd: bundle.join("Contents/MacOS/otd"),
            stamp_file: home.join(STAMP_FILE),
        }
    }

    fn status(&self) -> SMAppServiceStatus {
        // SAFETY: a property read.
        unsafe { self.service.status() }
    }

    /// Bring the daemon up and keep at it until it answers.
    fn run(&self) {
        let registered = if self.status() != SMAppServiceStatus::Enabled {
            // First launch: register the agent once.
            self.register();
            true
        } else if self.daemon_changed() {
            // An update replaced `Contents/MacOS/otd` on disk, but launchd keeps running the old
            // process (or, after a move from the SwiftUI app, another bundle's): restart it.
            self.unregister();
            self.register();
            true
        } else {
            // The usual launch: the daemon has been running since login.
            false
        };
        self.until_answered(registered);
    }

    /// Nudge launchd, round after round, until the daemon answers. Registering is not proof it
    /// runs: after an update launchd can hold a job pinned to the old build's login-item record
    /// while `status` reads enabled.
    fn until_answered(&self, mut registered: bool) {
        let began = Instant::now();
        let mut round = 0;
        loop {
            for step in plan::steps(round, registered) {
                if self.status() == SMAppServiceStatus::RequiresApproval {
                    eprintln!("ot-app: allow OpenThrottle in System Settings › Login Items");
                    self.until_approved();
                    continue;
                }
                match step {
                    plan::Step::Wait(seconds) => {
                        if self.answers_within(Duration::from_secs_f64(seconds)) {
                            eprintln!(
                                "ot-app: the daemon answered after {:?}, round {round}",
                                began.elapsed()
                            );
                            return;
                        }
                    }
                    plan::Step::Kickstart => kickstart(),
                    plan::Step::Reregister => {
                        self.unregister();
                        self.register();
                        registered = true;
                    }
                }
            }
            round += 1;
        }
    }

    /// While the login item waits on the user, registering again would only repeat the system's
    /// notification. Returns once it is allowed or the daemon answers.
    fn until_approved(&self) {
        loop {
            if self.answers_within(Duration::from_secs_f64(plan::APPROVAL_POLL)) {
                return;
            }
            if self.status() != SMAppServiceStatus::RequiresApproval {
                return;
            }
        }
    }

    /// Whether the daemon accepts a connection within `limit`, looking every 100 ms. A socket file
    /// a dead daemon left behind refuses the connection.
    fn answers_within(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if std::os::unix::net::UnixStream::connect(&self.socket).is_ok() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn register(&self) {
        // SAFETY: registers the agent whose plist is in this bundle.
        match unsafe { self.service.registerAndReturnError() } {
            Ok(()) => {}
            // It fails while approval is pending; the status says so and the loop waits for it.
            Err(err) if self.status() == SMAppServiceStatus::RequiresApproval => {
                let _ = err;
            }
            Err(err) => eprintln!(
                "ot-app: registering the daemon failed: {}",
                err.localizedDescription()
            ),
        }
        self.record_stamp();
    }

    fn unregister(&self) {
        // SAFETY: unregisters this bundle's agent; a failure only means it was not registered.
        if let Err(err) = unsafe { self.service.unregisterAndReturnError() } {
            eprintln!(
                "ot-app: unregistering the daemon: {}",
                err.localizedDescription()
            );
        }
    }

    /// Whether the bundled `otd` is not the one last registered. With no stamp yet (the first
    /// launch of this app) it counts as changed, which restarts a daemon another build started.
    fn daemon_changed(&self) -> bool {
        let recorded = std::fs::read_to_string(&self.stamp_file).ok();
        stamp(&self.otd).is_some_and(|now| recorded.as_deref() != Some(now.as_str()))
    }

    fn record_stamp(&self) {
        if let Some(now) = stamp(&self.otd) {
            if let Some(dir) = self.stamp_file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&self.stamp_file, now);
        }
    }
}

/// Identifies the bundled `otd` file: replacing it (any update) changes its inode, and a rebuild
/// its size or modification time.
fn stamp(otd: &Path) -> Option<String> {
    let meta = std::fs::metadata(otd).ok()?;
    Some(format!("{}-{}-{}", meta.ino(), meta.size(), meta.mtime()))
}

/// `launchctl kickstart`: start the job now if launchd has it and it is not running, which is all a
/// daemon stopped with `ot daemon stop` needs. Cut short: on a job that keeps failing, launchctl
/// blocks until the job's ThrottleInterval lets it try.
fn kickstart() {
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    let target = format!("gui/{uid}/{}", plan::label(PLIST_NAME));
    let Ok(mut child) = Command::new("/bin/launchctl")
        .args(["kickstart", &target])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let deadline = Instant::now() + Duration::from_secs_f64(plan::KICKSTART_LIMIT);
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// What to try next while the daemon does not answer; pure, so it is tested here.
mod plan {
    /// One step of a round.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(super) enum Step {
        /// Give launchd this many seconds, looking for the daemon throughout.
        Wait(f64),
        /// Ask launchd to start the job now.
        Kickstart,
        /// Unregister the login item and register it again: the only thing that replaces a job
        /// launchd holds against a login-item record macOS has since thrown away.
        Reregister,
    }

    /// How long each round waits before registering again. A round must outlast the agent's
    /// ThrottleInterval (1 s in the bundled plist), hence the first two; the third outlasts
    /// launchd's default of 10 s.
    const WAITS: [f64; 7] = [1.5, 2.5, 11.0, 5.0, 11.0, 15.0, 30.0];
    /// How long a kickstarted daemon gets before the login item is registered again.
    const KICKSTART_WAIT: f64 = 3.0;
    /// How long `launchctl kickstart` itself may take.
    pub(super) const KICKSTART_LIMIT: f64 = 2.0;
    /// How often to look while the user has yet to allow the login item.
    pub(super) const APPROVAL_POLL: f64 = 2.0;

    /// The wait of round `round`; the last one repeats.
    pub(super) fn wait(round: usize) -> f64 {
        WAITS[round.min(WAITS.len() - 1)]
    }

    /// The steps of round `round`. When this start has not registered yet (a launch that found
    /// the agent enabled and current), the daemon may only be stopped: kickstart before replacing.
    pub(super) fn steps(round: usize, registered: bool) -> Vec<Step> {
        let wait = Step::Wait(wait(round));
        if registered {
            vec![wait, Step::Reregister]
        } else {
            vec![
                wait,
                Step::Kickstart,
                Step::Wait(KICKSTART_WAIT),
                Step::Reregister,
            ]
        }
    }

    /// The launchd label of the agent whose plist is `plist`.
    pub(super) fn label(plist: &str) -> &str {
        plist.strip_suffix(".plist").unwrap_or(plist)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn waits_grow_then_repeat_the_last() {
            assert!((wait(0) - 1.5).abs() < f64::EPSILON);
            assert!((wait(6) - 30.0).abs() < f64::EPSILON);
            assert!((wait(40) - 30.0).abs() < f64::EPSILON);
        }

        #[test]
        fn a_start_that_has_not_registered_kickstarts_first() {
            assert_eq!(
                steps(0, false),
                [
                    Step::Wait(1.5),
                    Step::Kickstart,
                    Step::Wait(3.0),
                    Step::Reregister
                ]
            );
            assert_eq!(steps(1, true), [Step::Wait(2.5), Step::Reregister]);
        }

        #[test]
        fn the_label_drops_the_extension() {
            assert_eq!(label("ai.openthrottle.otd.plist"), "ai.openthrottle.otd");
            assert_eq!(label("ai.openthrottle.otd"), "ai.openthrottle.otd");
        }
    }
}
