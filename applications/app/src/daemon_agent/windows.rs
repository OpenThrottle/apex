//! Windows: an entry in the user's own `Run` key starts `otdw` at sign-in, which runs `otd` without a
//! window and starts it again after a crash (`ot_platform::windows`: `login` says why not a scheduled
//! task, `supervisor` how it stops). `ot service install` writes the same entry, and `ot uninstall`
//! removes it. Whether the user turned the entry off in Startup apps is theirs to say: it is shown,
//! and never changed.
//!
//! Nothing happens unless `otdw.exe` and `otd.exe` are beside the app and it is a packaged build, or
//! `OT_DAEMON_AGENT=1` says to take it for one.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

use ot_platform::process::{no_window, spawn_detached};
use ot_platform::windows::{login, pipe, supervisor};
use ot_ui::DaemonLifecycle;

use super::{Link, Reason, Run, STAMP_FILE};
use crate::daemon_health::Registration;

/// How often to look whether the user turned the entry off or on.
const LOOK: Duration = Duration::from_secs(20);

/// Open Settings › Apps › Startup, where the user turns the entry on and off.
pub(crate) fn open_login_settings() {
    if let Err(err) = Command::new("explorer.exe")
        .arg("ms-settings:startupapps")
        .spawn()
    {
        eprintln!("ot-app: could not open the Startup apps settings: {err}");
    }
}

/// The `ot` beside the app, and what runs the agent, when this is a packaged app.
pub(super) fn packaged(home: &Path) -> Option<(PathBuf, Run)> {
    let asked = std::env::var_os("OT_DAEMON_AGENT").is_some_and(|value| value == "1");
    if !asked && ot_api::version::track() == ot_api::version::Track::Dev {
        return None;
    }
    let exe = ot_platform::files::canonicalize(&std::env::current_exe().ok()?).ok()?;
    let dir = exe.parent()?;
    let (otd, otdw) = (dir.join("otd.exe"), dir.join("otdw.exe"));
    if !otd.is_file() || !otdw.is_file() {
        return None;
    }
    let ot = dir.join("ot.exe");
    let agent = (ot.clone(), home.to_path_buf());
    let run = move |link: Link, repair: &dyn Fn()| {
        let (ot, home) = agent;
        let agent = Agent::new(otd, otdw, ot, home, link);
        agent.refresh();
        repair();
        agent.serve();
    };
    Some((ot, Box::new(run)))
}

struct Agent {
    otd: PathBuf,
    otdw: PathBuf,
    ot: PathBuf,
    home: PathBuf,
    /// What `otd` is started with.
    args: Vec<String>,
    /// The entry's name.
    entry: String,
    socket: PathBuf,
    stamp_file: PathBuf,
    link: Link,
}

impl Agent {
    fn new(otd: PathBuf, otdw: PathBuf, ot: PathBuf, home: PathBuf, link: Link) -> Self {
        let own = std::env::var_os("OTD_SOCKET").map(PathBuf::from);
        let mut args = vec!["--resolve-path".to_owned()];
        if let Some(socket) = &own {
            args.extend(["--socket".to_owned(), socket.display().to_string()]);
        }
        let socket = own.unwrap_or_else(|| home.join(r".openthrottle\apex\otd.sock"));
        Self {
            otd,
            otdw,
            ot,
            home,
            args,
            entry: login::name(),
            stamp_file: socket.with_file_name(STAMP_FILE),
            socket,
            link,
        }
    }

    /// Start at launch, then once more for every ask, for as long as the app runs.
    fn serve(&self) {
        let mut reason = Reason::Launch;
        loop {
            self.run(reason);
            match self.link.next_while(LOOK, || self.refresh()) {
                Some(next) => reason = next,
                None => return,
            }
        }
    }

    /// Read again whether `otd` starts at sign-in.
    fn refresh(&self) {
        self.link.set_registration(match login::entry(&self.entry) {
            None => Registration::NotRegistered,
            Some(_) if login::is_turned_off(&self.entry) => Registration::TurnedOff,
            Some(_) => Registration::Enabled,
        });
    }

    /// Bring the daemon up and keep at it until it answers or an ask replaces this start.
    fn run(&self, reason: Reason) {
        let restart = match reason {
            Reason::Restart => {
                self.link.set(DaemonLifecycle::Starting);
                true
            }
            Reason::TryAgain => {
                self.link.set(DaemonLifecycle::Starting);
                false
            }
            Reason::Launch if login::entry(&self.entry).is_none() => {
                self.link.set(DaemonLifecycle::Registering);
                self.daemon_changed()
            }
            Reason::Launch if self.daemon_changed() => {
                // An update replaced `otd.exe`, and the old one still runs.
                self.link.set(DaemonLifecycle::Updating);
                true
            }
            Reason::Launch => {
                self.link.set(DaemonLifecycle::Starting);
                false
            }
        };
        self.register();
        if restart {
            self.stop();
        }
        self.record_stamp();
        self.until_answered();
    }

    /// Write the entry, when it does not start this app's daemon.
    fn register(&self) {
        let command = login::command(&self.otdw, &self.args);
        if login::entry(&self.entry).as_deref() != Some(command.as_str())
            && let Err(err) = login::set(&self.entry, &command)
        {
            // It runs all the same, until the user signs out.
            eprintln!("ot-app: registering the daemon failed: {err}");
            let reason = format!("otd will not start when you sign in: {err}");
            self.link.set_registration(Registration::Failed(reason));
            return;
        }
        self.refresh();
    }

    /// Start `otdw` whenever none runs, round after round, until the daemon answers.
    fn until_answered(&self) {
        let began = Instant::now();
        for round in 0.. {
            let started = match plan::step(round, supervisor::is_running(&self.socket)) {
                _ if self.answers() => Ok(()),
                plan::Step::Wait => Ok(()),
                plan::Step::Start => self.start(),
                plan::Step::Restart => {
                    self.stop();
                    self.start()
                }
            };
            if let Err(err) = started {
                eprintln!("ot-app: starting the daemon failed: {err}");
                self.link.set(DaemonLifecycle::Failed {
                    reason: format!("{} did not start: {err}", self.otdw.display()),
                });
            }
            if self.answers_within(plan::wait(round)) {
                eprintln!("ot-app: the daemon answered after {:?}", began.elapsed());
                self.link.set(DaemonLifecycle::Running);
                return;
            }
            if self.link.replaced() {
                return;
            }
        }
    }

    fn start(&self) -> io::Result<()> {
        let mut command = Command::new(&self.otdw);
        command
            .args(&self.args)
            .current_dir(&self.home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        spawn_detached(&mut command).map(drop)
    }

    /// Stop the daemon, whoever started it, and what keeps it running.
    fn stop(&self) {
        supervisor::release(&self.socket);
        let mut command = Command::new(&self.ot);
        command
            .args(["daemon", "stop", "--socket"])
            .arg(&self.socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        match no_window(&mut command).output() {
            Ok(out) if out.status.success() => {}
            Ok(out) => eprintln!(
                "ot-app: ot daemon stop failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            Err(err) => eprintln!("ot-app: could not run {}: {err}", self.ot.display()),
        }
        if let Err(err) = supervisor::stop(&self.socket) {
            eprintln!("ot-app: {err}");
        }
    }

    fn answers(&self) -> bool {
        pipe::is_served(&self.socket).unwrap_or(false)
    }

    /// Whether the daemon serves its pipe within `limit`, looking every 100 ms. Gives up early when
    /// an ask replaces the start.
    fn answers_within(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if self.answers() {
                return true;
            }
            if Instant::now() >= deadline || self.link.replaced() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Whether `otd.exe` is not the one last started. With no stamp yet it counts as changed, which
    /// replaces a daemon another copy started.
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

/// Identifies the `otd.exe` file: another copy has another path, and an update changes its size or
/// its time.
fn stamp(otd: &Path) -> Option<String> {
    let meta = std::fs::metadata(otd).ok()?;
    let changed = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(format!(
        "{}-{}-{}",
        otd.display(),
        meta.len(),
        changed.as_nanos()
    ))
}

/// What to do while the daemon does not answer; pure, so it is tested here.
mod plan {
    use std::time::Duration;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Step {
        /// `otdw` is at it.
        Wait,
        Start,
        /// `otdw` has been at it for long enough: start over.
        Restart,
    }

    /// The round after which a daemon that `otdw` keeps starting is given up on.
    const PATIENCE: usize = 3;

    pub(super) const fn step(round: usize, supervised: bool) -> Step {
        match (supervised, round) {
            (false, _) => Step::Start,
            (true, 0..PATIENCE) => Step::Wait,
            (true, _) => Step::Restart,
        }
    }

    /// How long round `round` lasts. Together the patient ones outlast a slow first start, which
    /// builds the database.
    pub(super) const fn wait(round: usize) -> Duration {
        Duration::from_secs(match round {
            0 => 5,
            1 => 15,
            _ => 40,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn what_keeps_it_running_is_started_when_gone_and_trusted_for_a_minute() {
            assert_eq!(step(0, false), Step::Start);
            assert_eq!(step(9, false), Step::Start);
            assert_eq!(step(0, true), Step::Wait);
            assert_eq!(step(2, true), Step::Wait);
            assert_eq!(step(3, true), Step::Restart);
            assert!((0..3).map(wait).sum::<Duration>() >= Duration::from_secs(60));
        }
    }
}
