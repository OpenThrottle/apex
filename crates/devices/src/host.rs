//! Listing the devices and changing whether they run.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::future::join_all;
use tokio::time::Instant;

use crate::android::{self, Connected, Link};
use crate::device::{DeviceKind, DeviceState, HostDevice, HostDeviceId};
use crate::discover::{Finder, Os, Requirement, SystemFinder, ToolState, ToolStatus, Tools};
use crate::helpers::Progress;
use crate::input::Key;
use crate::run::{Invocation, Output, Runner, Started, SystemRunner, last_lines};
use crate::screen::Screen;
use crate::server;
use crate::simctl;

mod apps;
mod controls;
mod helpers;

/// A command that only reads. The first one after a restart of the Mac also starts the tool's service.
const READ_LIMIT: Duration = Duration::from_secs(20);
/// Asking one Android device about itself; one that hangs must not hold up the list for long.
const DEVICE_LIMIT: Duration = Duration::from_secs(5);
/// `simctl boot` and `simctl shutdown`.
const CHANGE_LIMIT: Duration = Duration::from_secs(60);
/// A first boot migrates data or starts cold, which takes minutes on a busy machine.
const BOOT_LIMIT: Duration = Duration::from_secs(300);
/// An emulator saves its state before it exits.
const STOP_LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(500);

/// Why an operation was refused or failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("there is no device {0}")]
    NotFound(HostDeviceId),
    #[error("{0}")]
    MissingTool(&'static str),
    #[error("{0} is not running: start it first")]
    NotRunning(String),
    #[error("{0} is still starting: try again in a moment")]
    Starting(String),
    #[error("{0} is a phone: turn it on and off by hand")]
    Physical(String),
    /// What to do about it, for the user.
    #[error("{0}")]
    NotReady(String),
    #[error("{0} did not start: {1}")]
    Boot(String, String),
    #[error("{0} did not shut down: {1}")]
    Shutdown(String, String),
    /// A device of a pool that is not leased.
    #[error("{0} is not leased: open it first")]
    NotLeased(String),
    /// The device, and why.
    #[error("{0} was not returned to its pool: {1}")]
    Return(String, String),
    /// The device, and why.
    #[error("the screen of {0} cannot be shown: {1}")]
    Screen(String, String),
    #[error("no screenshot of {0} could be taken: {1}")]
    Screenshot(String, String),
    #[error("{0} did not take the input: {1}")]
    Input(String, String),
    #[error("{1} has no {0} button")]
    NoButton(&'static str, DeviceKind),
    /// The device, and why.
    #[error("{0} was not folded or unfolded: {1}")]
    Fold(String, String),
    #[error("{0} cannot be folded from here")]
    NoFold(String),
    /// The device, and why.
    #[error("the settings of {0} could not be read: {1}")]
    Controls(String, String),
    #[error("{0} was not changed: {1}")]
    Change(String, String),
    #[error("the app on {0} could not be inspected: {1}")]
    Inspect(String, String),
    /// The device, and why.
    #[error("the app was not installed on {0}: {1}")]
    Install(String, String),
    /// Where a helper was not updated, and why.
    #[error("the helper on {0} was not updated: {1}")]
    Helper(String, String),
    /// The app, the device, and why.
    #[error("{0} was not opened on {1}: {2}")]
    Launch(String, String, String),
    /// A change that makes no sense, or not on this kind of device.
    #[error("{0}")]
    Refused(String),
    #[error("{0:?} is not a key to press: send it as text")]
    NoKey(Key),
    /// A device of a machine that was removed.
    #[error("{0} is not one of the machines in Settings › Devices")]
    NoMachine(String),
    /// A device of a pool that was removed, or while pools are off.
    #[error("{0} is not one of the Simlock pools in Settings › Devices, or they are off there")]
    NoPool(String),
    /// The machine, and why.
    #[error("{0} cannot be reached: {1}")]
    Offline(String, String),
}

/// The devices of this machine and what listing them needed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub devices: Vec<HostDevice>,
    pub tools: Vec<ToolStatus>,
}

/// An emulator this host started.
struct Emulator {
    process: Box<dyn Started>,
    /// It finished starting, so its exit is not a failed start.
    booted: bool,
}

/// Lists, boots, attaches to and shuts down devices. Cheap to clone; every clone knows the emulators
/// the others started. Dropping it leaves the devices running.
#[derive(Clone)]
pub struct DeviceHost {
    finder: Arc<dyn Finder>,
    runner: Arc<dyn Runner>,
    /// The emulators started here, by AVD name.
    emulators: Arc<Mutex<HashMap<String, Emulator>>>,
    /// Why an AVD's last start failed, by its name.
    failures: Arc<Mutex<HashMap<String, String>>>,
    /// Held while an emulator is started, so two calls cannot start one AVD twice.
    starting: Arc<tokio::sync::Mutex<()>>,
    /// The program that has the simulator helper in it, see [`crate::simulator_helper`].
    helper: Option<PathBuf>,
    /// The screens that are open, by device. Each is locked while it opens, so two calls share one.
    screens: Arc<Mutex<HashMap<HostDeviceId, OpenScreen>>>,
    /// What is done about the server on each Android device, by serial.
    servers: Progress<String>,
    /// Held while a device is given the server, by serial, so that two calls do not write one file.
    pushing: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    /// The only device there is, always running: one leased from a pool. The runner is its helper too.
    leased: Option<HostDevice>,
}

type OpenScreen = Arc<tokio::sync::Mutex<Weak<Screen>>>;

impl std::fmt::Debug for DeviceHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceHost").finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What a command that failed said.
fn complaint(output: &Output) -> String {
    let said = last_lines(&output.stderr, 3);
    if said.is_empty() {
        last_lines(&output.stdout, 3)
    } else {
        said
    }
}

/// The names of the tools on a pool's machine, which finds them itself.
struct PoolTools;

impl Finder for PoolTools {
    fn tools(&self) -> Tools {
        Tools {
            os: Os::MacOs,
            xcode: Some(PathBuf::from("/simlock")),
            adb: Some(PathBuf::from("adb")),
            emulator: None,
            gpu: false,
            helpers: None,
        }
    }

    fn avd_config(&self, _: &str) -> Option<String> {
        None
    }
}

impl DeviceHost {
    /// The real tools of this machine. Its methods need a tokio runtime. The running program is also
    /// the simulator helper: its `main` has to call [`crate::simulator_helper`] when it is started with
    /// [`crate::SIMULATOR_HELPER_ARG`].
    #[must_use]
    pub fn system() -> Self {
        Self {
            helper: std::env::current_exe().ok(),
            ..Self::new(Arc::new(SystemFinder::new()), Arc::new(SystemRunner))
        }
    }

    #[must_use]
    pub fn new(finder: Arc<dyn Finder>, runner: Arc<dyn Runner>) -> Self {
        Self {
            finder,
            runner,
            emulators: Arc::default(),
            failures: Arc::default(),
            starting: Arc::default(),
            helper: None,
            screens: Arc::default(),
            servers: Progress::default(),
            pushing: Arc::default(),
            leased: None,
        }
    }

    /// One device leased from a pool, by its simulator id or its `adb` serial, whose tools `runner`
    /// runs on the pool's machine.
    #[must_use]
    pub(crate) fn leased(device: HostDevice, runner: Arc<dyn Runner>) -> Self {
        Self {
            leased: Some(device),
            ..Self::new(Arc::new(PoolTools), runner)
        }
    }

    /// With `program` as the simulator helper.
    #[must_use]
    pub(crate) fn with_helper(mut self, program: PathBuf) -> Self {
        self.helper = Some(program);
        self
    }

    /// Every device, and where each tool stands. Never an error: a tool that is missing or fails is a
    /// [`ToolStatus`], and the devices of the other tools are still listed.
    pub async fn list(&self) -> Listing {
        let tools = self.finder.tools();
        let (mut listing, android) = tokio::join!(self.list_ios(&tools), self.list_android(&tools));
        listing.devices.extend(android.devices);
        listing.tools.extend(android.tools);
        listing
    }

    /// Start a device that is shut down, without a window. Returns once the start is under way, with
    /// the device [`DeviceState::Booting`]; [`Self::attach`] waits for it to finish. A device that
    /// already runs is returned as it is.
    pub async fn boot(&self, id: &HostDeviceId) -> Result<HostDevice, Error> {
        let _starting = match id {
            HostDeviceId::Simulator(_) => None,
            _ => Some(self.starting.lock().await),
        };
        let tools = self.finder.tools();
        let mut device = self.find(&tools, id).await?;
        if device.kind == DeviceKind::AndroidPhysical {
            return Err(Error::Physical(device.name));
        }
        if device.state != DeviceState::Shutdown {
            return Ok(device);
        }
        match id {
            HostDeviceId::Simulator(udid) => {
                self.simctl(&tools, &["boot", udid], CHANGE_LIMIT)
                    .await?
                    .map_err(|said| Error::Boot(device.name.clone(), said))?;
            }
            HostDeviceId::Avd(avd) => self.start_emulator(&tools, avd, &device.name)?,
            // Listed only while it is connected, so never shut down.
            HostDeviceId::Adb(_) | HostDeviceId::Pool(_) => {
                return Err(Error::NotRunning(device.name));
            }
        }
        device.state = DeviceState::Booting;
        device.problem = None;
        Ok(device)
    }

    /// The device as it is now, when it runs or is starting. Otherwise the error [`Self::attach`]
    /// gives for it, without waiting.
    pub async fn running(&self, id: &HostDeviceId) -> Result<HostDevice, Error> {
        let device = self.find(&self.finder.tools(), id).await?;
        match (device.state, device.problem.clone()) {
            (DeviceState::Shutdown, Some(problem)) => Err(Error::Boot(device.name, problem)),
            (DeviceState::Shutdown, None) => Err(Error::NotRunning(device.name)),
            (_, Some(problem)) => Err(Error::NotReady(problem)),
            (DeviceState::Booting | DeviceState::Booted, None) => Ok(device),
        }
    }

    /// Get a running device ready to use: waits until one that is starting has finished, whoever
    /// started it. One that is shut down is [`Error::NotRunning`], or [`Error::Boot`] with the reason
    /// when its start just failed.
    pub async fn attach(&self, id: &HostDeviceId) -> Result<HostDevice, Error> {
        let deadline = Instant::now() + BOOT_LIMIT;
        loop {
            let device = self.running(id).await?;
            if device.state == DeviceState::Booted {
                if let HostDeviceId::Simulator(udid) = id
                    && self.leased.is_none()
                {
                    // `simctl` calls it booted before its home screen is up.
                    let left = deadline.saturating_duration_since(Instant::now());
                    self.simctl(&self.finder.tools(), &["bootstatus", udid], left)
                        .await?
                        .map_err(|said| Error::Boot(device.name.clone(), said))?;
                }
                return Ok(device);
            }
            if Instant::now() >= deadline {
                return Err(Error::Boot(
                    device.name,
                    format!("still starting after {} s", BOOT_LIMIT.as_secs()),
                ));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Shut a simulator or an emulator down, whoever started it, and wait until it has stopped. One
    /// that is already shut down is left alone; a phone is refused.
    pub async fn shutdown(&self, id: &HostDeviceId) -> Result<(), Error> {
        let tools = self.finder.tools();
        let device = self.find(&tools, id).await?;
        if device.kind == DeviceKind::AndroidPhysical {
            return Err(Error::Physical(device.name));
        }
        if device.state == DeviceState::Shutdown {
            return Ok(());
        }
        let failed = |said: String| Error::Shutdown(device.name.clone(), said);
        if let HostDeviceId::Simulator(udid) = id {
            return self
                .simctl(&tools, &["shutdown", udid], CHANGE_LIMIT)
                .await?
                .map_err(failed);
        }
        if let HostDeviceId::Avd(avd) = id
            && let Some(emulator) = lock(&self.emulators).get_mut(avd)
        {
            // Its exit is asked for, not a failed start.
            emulator.booted = true;
            if device.serial.is_none() {
                // `adb` does not see it yet.
                emulator.process.stop();
            }
        }
        if let (Some(adb), Some(serial)) = (&tools.adb, &device.serial) {
            let kill = Invocation::new(adb, &["-s", serial, "emu", "kill"]);
            self.checked(&kill, READ_LIMIT).await.map_err(failed)?;
        }
        // Until it has gone, its AVD cannot be started again.
        let deadline = Instant::now() + STOP_LIMIT;
        loop {
            match self.find(&tools, id).await {
                Ok(device) if device.state != DeviceState::Shutdown => {}
                Ok(_) | Err(Error::NotFound(_)) => return Ok(()),
                Err(err) => return Err(err),
            }
            if Instant::now() >= deadline {
                return Err(failed(format!(
                    "still running after {} s",
                    STOP_LIMIT.as_secs()
                )));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Connect to a running device's screen, waiting for one that is starting as [`Self::attach`]
    /// does. Everyone who opens a device gets the same [`Screen`] while one of them holds it.
    pub async fn open(&self, id: &HostDeviceId) -> Result<Arc<Screen>, Error> {
        let slot = {
            let mut screens = lock(&self.screens);
            // One nobody opens or holds.
            screens.retain(|_, slot| {
                Arc::strong_count(slot) > 1
                    || slot.try_lock().is_ok_and(|held| held.strong_count() > 0)
            });
            Arc::clone(screens.entry(id.clone()).or_default())
        };
        let mut open = slot.lock().await;
        if let Some(screen) = open.upgrade()
            && !screen.is_closed()
        {
            return Ok(screen);
        }
        let device = self.attach(id).await?;
        let failed = |why: String| Error::Screen(device.name.clone(), why);
        let tools = self.finder.tools();
        let start = match (id, &device.serial) {
            _ if self.leased.is_some() => Invocation::new(Path::new("simlock"), &[]),
            (HostDeviceId::Simulator(udid), _) => {
                let xcode = tools
                    .xcode
                    .as_ref()
                    .ok_or(Error::MissingTool("Install Xcode"))?;
                let helper = match &tools.helpers {
                    Some(there) => there
                        .simulator
                        .as_ref()
                        .map_err(|why| failed(why.clone()))?,
                    None => self
                        .helper
                        .as_ref()
                        .ok_or_else(|| failed("the simulator helper was not found".to_owned()))?,
                };
                simctl::helper(helper, xcode, udid)
            }
            (_, Some(serial)) => {
                let adb = tools
                    .adb
                    .as_ref()
                    .ok_or(Error::MissingTool("Install Android SDK Platform-Tools"))?;
                let there = tools.helpers.as_ref().map(|there| there.server.as_path());
                let pushed = self.push_server(adb, serial, there).await;
                pushed.map_err(failed)?;
                server::start(adb, serial)
            }
            (_, None) => return Err(Error::NotRunning(device.name)),
        };
        let connection = self
            .runner
            .connect(&start)
            .map_err(|err| failed(err.to_string()))?;
        let screen = Screen::start(&device, connection).await?;
        *open = Arc::downgrade(&screen);
        Ok(screen)
    }

    /// The device's screen, when someone holds it open. Never waits.
    #[must_use]
    pub fn opened(&self, id: &HostDeviceId) -> Option<Arc<Screen>> {
        let slot = lock(&self.screens).get(id).cloned()?;
        let screen = slot.try_lock().ok()?.upgrade()?;
        (!screen.is_closed()).then_some(screen)
    }

    /// A PNG of the whole screen at its full size. It takes the platform's own tool, so nobody has to
    /// watch the device and whoever does is not disturbed.
    pub async fn screenshot(&self, id: &HostDeviceId) -> Result<Vec<u8>, Error> {
        let device = self.running(id).await?;
        if device.state == DeviceState::Booting {
            return Err(Error::Starting(device.name));
        }
        let failed = |why: String| Error::Screenshot(device.name.clone(), why);
        let tools = self.finder.tools();
        match (id, &device.serial) {
            (HostDeviceId::Simulator(udid), _) => {
                let xcode = tools
                    .xcode
                    .as_ref()
                    .ok_or(Error::MissingTool("Install Xcode"))?;
                let file = self.runner.file("screen.png", b"").await;
                let file = file.map_err(|err| failed(err.to_string()))?;
                let take = simctl::screenshot(xcode, udid, &file.path);
                self.checked(&take, READ_LIMIT).await.map_err(failed)?;
                let taken = self.runner.read(&file).await;
                taken.map_err(|err| failed(err.to_string()))
            }
            (_, Some(serial)) => {
                let adb = tools
                    .adb
                    .as_ref()
                    .ok_or(Error::MissingTool("Install Android SDK Platform-Tools"))?;
                let take = android::screenshot(adb, serial);
                let text = self.checked(&take, READ_LIMIT).await.map_err(failed)?;
                let text: String = text.split_whitespace().collect();
                BASE64.decode(text).map_err(|err| failed(err.to_string()))
            }
            (_, None) => Err(Error::NotRunning(device.name)),
        }
    }

    /// Fold a running foldable emulator, or unfold it. Its screen changes shape. Any other device is
    /// [`Error::NoFold`].
    pub async fn fold(&self, id: &HostDeviceId, folded: bool) -> Result<(), Error> {
        let tools = self.finder.tools();
        let device = self.running(id).await?;
        if device.kind != DeviceKind::AndroidEmulator || device.foldable != Some(true) {
            return Err(Error::NoFold(device.name));
        }
        let (Some(adb), Some(serial)) = (&tools.adb, &device.serial) else {
            return Err(Error::Starting(device.name));
        };
        let said = self
            .checked(&android::fold(adb, serial, folded), DEVICE_LIMIT)
            .await
            .and_then(|said| android::console_answer(&said));
        said.map_err(|said| Error::Fold(device.name, said))
    }

    /// The device, looked up with its own platform's tools only.
    async fn find(&self, tools: &Tools, id: &HostDeviceId) -> Result<HostDevice, Error> {
        if let Some(leased) = &self.leased {
            let leased = Some(leased).filter(|device| device.id == *id);
            return leased.cloned().ok_or_else(|| Error::NotFound(id.clone()));
        }
        let listing = match id {
            HostDeviceId::Simulator(_) => self.list_ios(tools).await,
            HostDeviceId::Avd(_) | HostDeviceId::Adb(_) => self.list_android(tools).await,
            HostDeviceId::Pool(_) => return Err(Error::NotFound(id.clone())),
        };
        if let Some(device) = listing.devices.into_iter().find(|device| device.id == *id) {
            return Ok(device);
        }
        // A tool that is broken is why the device is not there; one that is missing may be.
        let wanted = |status: &ToolStatus| match id {
            HostDeviceId::Simulator(_) => true,
            HostDeviceId::Avd(_) => status.requirement == Requirement::Emulator,
            HostDeviceId::Adb(_) => status.requirement == Requirement::PlatformTools,
            HostDeviceId::Pool(_) => false,
        };
        Err(listing
            .tools
            .into_iter()
            .filter(wanted)
            .find_map(|status| match status.state {
                ToolState::Failed(said) => Some(Error::NotReady(said)),
                ToolState::Missing | ToolState::Unsupported => status.fix.map(Error::MissingTool),
                ToolState::Ready => None,
            })
            .unwrap_or_else(|| Error::NotFound(id.clone())))
    }

    /// Run a command that has to succeed. The error is what it said.
    async fn checked(&self, invocation: &Invocation, limit: Duration) -> Result<String, String> {
        match self.runner.run(invocation, limit).await {
            Ok(output) if output.success => Ok(output.stdout),
            Ok(output) => Err(complaint(&output)),
            Err(err) => Err(err.to_string()),
        }
    }

    /// Run `simctl`. The outer error is a missing Xcode, the inner one what `simctl` said.
    async fn simctl(
        &self,
        tools: &Tools,
        args: &[&str],
        limit: Duration,
    ) -> Result<Result<(), String>, Error> {
        let xcode = tools
            .xcode
            .as_ref()
            .ok_or(Error::MissingTool("Install Xcode"))?;
        let result = self.checked(&simctl::invocation(xcode, args), limit).await;
        Ok(match result {
            // Someone else was faster: it already is as asked.
            Err(said)
                if (args[0] == "boot" && said.contains("current state: Boot"))
                    || (args[0] == "shutdown" && said.contains("current state: Shutdown")) =>
            {
                Ok(())
            }
            other => other.map(|_| ()),
        })
    }

    async fn list_ios(&self, tools: &Tools) -> Listing {
        let only = |state| Listing {
            devices: Vec::new(),
            tools: vec![ToolStatus::new(Requirement::Xcode, state)],
        };
        if tools.os != Os::MacOs {
            return only(ToolState::Unsupported);
        }
        let Some(xcode) = &tools.xcode else {
            return only(ToolState::Missing);
        };
        let list = simctl::invocation(xcode, &["list", "-j", "devices"]);
        let devices = match self.checked(&list, READ_LIMIT).await {
            Ok(json) => match simctl::parse_list(&json) {
                Ok(devices) => devices,
                Err(err) => {
                    return only(ToolState::Failed(format!(
                        "simctl's list of devices could not be read: {err}"
                    )));
                }
            },
            Err(said) => return only(ToolState::Failed(said)),
        };
        Listing {
            tools: vec![
                ToolStatus::new(Requirement::Xcode, ToolState::Ready),
                ToolStatus::new(Requirement::Simulator, some_or_missing(devices.is_empty())),
            ],
            devices,
        }
    }

    async fn list_android(&self, tools: &Tools) -> Listing {
        let ((avds, emulator), (connected, adb)) =
            tokio::join!(self.avds(tools), self.connected(tools));
        let mut statuses = vec![
            ToolStatus::new(Requirement::PlatformTools, adb),
            ToolStatus::new(Requirement::Emulator, emulator.clone()),
        ];
        if emulator == ToolState::Ready {
            statuses.push(ToolStatus::new(
                Requirement::Avd,
                some_or_missing(avds.is_empty()),
            ));
        }

        let running = |avd: &str| {
            connected
                .iter()
                .position(|device| device.id == HostDeviceId::Avd(avd.to_owned()))
        };
        self.forget_exited();
        let mut devices: Vec<HostDevice> = avds
            .iter()
            .filter(|avd| running(avd).is_none())
            .map(|avd| self.idle_avd(avd))
            .collect();
        for device in &connected {
            if let HostDeviceId::Avd(avd) = &device.id
                && device.state == DeviceState::Booted
                && let Some(emulator) = lock(&self.emulators).get_mut(avd)
            {
                emulator.booted = true;
            }
        }
        devices.extend(connected);
        devices.sort_by(|a, b| {
            (a.kind == DeviceKind::AndroidPhysical, &a.name)
                .cmp(&(b.kind == DeviceKind::AndroidPhysical, &b.name))
        });
        Listing {
            devices,
            tools: statuses,
        }
    }

    /// The names of the AVDs.
    async fn avds(&self, tools: &Tools) -> (Vec<String>, ToolState) {
        let Some(emulator) = &tools.emulator else {
            return (Vec::new(), ToolState::Missing);
        };
        let list = Invocation::new(emulator, &["-list-avds"]);
        match self.checked(&list, READ_LIMIT).await {
            Ok(text) => (android::parse_avds(&text), ToolState::Ready),
            Err(said) => (Vec::new(), ToolState::Failed(said)),
        }
    }

    /// The emulators and phones `adb` is connected to.
    async fn connected(&self, tools: &Tools) -> (Vec<HostDevice>, ToolState) {
        let Some(adb) = &tools.adb else {
            return (Vec::new(), ToolState::Missing);
        };
        let list = Invocation::new(adb, &["devices", "-l"]);
        match self.checked(&list, READ_LIMIT).await {
            Ok(text) => {
                let found = android::parse_devices(&text);
                let devices = join_all(found.into_iter().map(|one| self.describe(adb, one))).await;
                (devices, ToolState::Ready)
            }
            Err(said) => (Vec::new(), ToolState::Failed(said)),
        }
    }

    /// Ask a connected device what it is.
    async fn describe(&self, adb: &Path, connected: Connected) -> HostDevice {
        let properties = async {
            if connected.link != Link::Ready {
                return android::Properties::default();
            }
            let ask = android::properties_of(adb, &connected.serial);
            // `pm` fails while Android starts, so the exit code says nothing about the rest.
            match self.runner.run(&ask, DEVICE_LIMIT).await {
                Ok(output) => android::parse_properties(&output.stdout),
                Err(_) => android::Properties::default(),
            }
        };
        let avd = async {
            if !connected.is_emulator() {
                return None;
            }
            // Answered by the emulator itself, so also before Android has started.
            let ask = Invocation::new(adb, &["-s", &connected.serial, "emu", "avd", "name"]);
            let text = self.checked(&ask, DEVICE_LIMIT).await.ok()?;
            android::parse_avd_name(&text)
        };
        let (properties, avd) = tokio::join!(properties, avd);
        let named = connected.model.clone().unwrap_or(connected.serial.clone());

        if !connected.is_emulator() {
            return HostDevice {
                id: HostDeviceId::Adb(connected.serial.clone()),
                machine: None,
                offline: false,
                name: named,
                kind: DeviceKind::AndroidPhysical,
                os_version: properties.os_version,
                state: if connected.link == Link::Ready && !properties.booted {
                    DeviceState::Booting
                } else {
                    DeviceState::Booted
                },
                foldable: properties.foldable,
                problem: connected.link.problem(),
                serial: Some(connected.serial),
            };
        }
        let mut device = avd.as_ref().map_or_else(
            || HostDevice {
                id: HostDeviceId::Adb(connected.serial.clone()),
                machine: None,
                offline: false,
                name: named,
                kind: DeviceKind::AndroidEmulator,
                os_version: None,
                state: DeviceState::Booting,
                foldable: None,
                serial: None,
                problem: None,
            },
            |avd| self.avd(avd),
        );
        // `offline` and `unauthorized` pass while an emulator starts.
        device.state = if properties.booted {
            DeviceState::Booted
        } else {
            DeviceState::Booting
        };
        device.os_version = properties.os_version.or(device.os_version);
        device.foldable = device.foldable.or(properties.foldable);
        device.serial = Some(connected.serial);
        device
    }

    /// An AVD as its settings describe it, shut down.
    fn avd(&self, avd: &str) -> HostDevice {
        let settings = self
            .finder
            .avd_config(avd)
            .map(|config| android::avd_settings(&config))
            .unwrap_or_default();
        HostDevice {
            id: HostDeviceId::Avd(avd.to_owned()),
            machine: None,
            offline: false,
            name: settings.name.unwrap_or_else(|| avd.replace('_', " ")),
            kind: DeviceKind::AndroidEmulator,
            os_version: settings.os_version,
            state: DeviceState::Shutdown,
            foldable: settings.foldable,
            serial: None,
            problem: None,
        }
    }

    /// An AVD `adb` does not see: shut down, or started here a moment ago.
    fn idle_avd(&self, avd: &str) -> HostDevice {
        let mut device = self.avd(avd);
        if lock(&self.emulators).contains_key(avd) {
            device.state = DeviceState::Booting;
        } else {
            device.problem = lock(&self.failures).get(avd).cloned();
        }
        device
    }

    /// Drop the emulators that have quit, keeping what one said that never finished starting.
    fn forget_exited(&self) {
        lock(&self.emulators).retain(|avd, emulator| {
            let Some(log) = emulator.process.exited() else {
                return true;
            };
            if !emulator.booted {
                lock(&self.failures).insert(avd.clone(), why_it_quit(&log));
            }
            false
        });
    }

    fn start_emulator(&self, tools: &Tools, avd: &str, name: &str) -> Result<(), Error> {
        let missing = |requirement| {
            Error::MissingTool(
                ToolStatus::new(requirement, ToolState::Missing)
                    .fix
                    .unwrap_or_default(),
            )
        };
        let emulator = tools
            .emulator
            .as_ref()
            .ok_or_else(|| missing(Requirement::Emulator))?;
        // Without it the emulator would run where nothing can reach it.
        if tools.adb.is_none() {
            return Err(missing(Requirement::PlatformTools));
        }
        lock(&self.failures).remove(avd);
        let process = self
            .runner
            .start(&android::start(emulator, avd, tools.gpu))
            .map_err(|err| Error::Boot(name.to_owned(), err.to_string()))?;
        lock(&self.emulators).insert(
            avd.to_owned(),
            Emulator {
                process,
                booted: false,
            },
        );
        Ok(())
    }
}

const fn some_or_missing(empty: bool) -> ToolState {
    if empty {
        ToolState::Missing
    } else {
        ToolState::Ready
    }
}

/// The reason in an emulator's log: its error lines, else its last ones.
fn why_it_quit(log: &str) -> String {
    let errors: Vec<&str> = log
        .lines()
        .filter_map(|line| {
            let (level, text) = line.split_once('|')?;
            matches!(level.trim(), "ERROR" | "FATAL").then(|| text.trim())
        })
        .collect();
    if errors.is_empty() {
        last_lines(log, 3)
    } else {
        errors.join(" ")
    }
}

#[cfg(test)]
mod tests;
