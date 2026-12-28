use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::io::AsyncBufReadExt as _;

use super::*;
use crate::run::{BoxFuture, Connection};
use crate::{server, wire};

pub(super) const SIMULATORS: &str = include_str!("../fixtures/simctl_devices.json");
const AVDS: &str = include_str!("../fixtures/emulator_list_avds.txt");
const AVD_CONFIG: &str = include_str!("../fixtures/avd_config.ini");
const ADB_EMULATOR: &str = include_str!("../fixtures/adb_devices_emulator.txt");
const ADB_NONE: &str = "List of devices attached\n\n";
pub(super) const AVD: &str = "Medium_Phone_API_36.0";

struct FakeFinder(Tools);

impl Finder for FakeFinder {
    fn tools(&self) -> Tools {
        self.0.clone()
    }

    fn avd_config(&self, name: &str) -> Option<String> {
        (name == AVD).then(|| AVD_CONFIG.to_owned())
    }
}

/// Answers by the command line, without its program's folder. The last answer added wins.
#[derive(Default)]
pub(super) struct FakeRunner {
    answers: Mutex<Vec<(String, Output)>>,
    ran: Mutex<Vec<String>>,
    /// What the started emulator printed when it quit; none while it runs.
    quit: Arc<Mutex<Option<String>>>,
    stopped: Arc<AtomicBool>,
    /// What the next helper says before it closes its output.
    pub(super) helper_says: Mutex<Vec<u8>>,
    /// What helpers answer to the questions they know.
    pub(super) helper_knows: Mutex<Vec<(&'static str, &'static str)>>,
    /// The files `simctl push` was given.
    pub(super) pushed: Mutex<Vec<String>>,
}

impl FakeRunner {
    pub(super) fn answer(&self, line: &str, success: bool, text: &str) {
        let (stdout, stderr) = if success { (text, "") } else { ("", text) };
        lock(&self.answers).push((
            line.to_owned(),
            Output {
                success,
                code: Some(i32::from(!success)),
                stdout: stdout.to_owned(),
                stderr: stderr.to_owned(),
            },
        ));
    }

    /// The commands run that change something.
    pub(super) fn changes(&self) -> Vec<String> {
        let reads = ["list", "devices", "-list-avds", "getprop", "avd name"];
        lock(&self.ran)
            .iter()
            .filter(|line| !reads.iter().any(|read| line.contains(read)))
            .cloned()
            .collect()
    }

    fn note(&self, invocation: &Invocation) -> String {
        let program = invocation.program.file_name().expect("a file name");
        let line = format!(
            "{} {}",
            program.to_string_lossy(),
            invocation.args.join(" ")
        );
        lock(&self.ran).push(line.clone());
        line
    }
}

impl Runner for FakeRunner {
    fn run<'a>(
        &'a self,
        invocation: &'a Invocation,
        _limit: Duration,
    ) -> BoxFuture<'a, std::io::Result<Output>> {
        let line = self.note(invocation);
        if line.starts_with("xcrun simctl push") {
            let payload = invocation
                .args
                .last()
                .and_then(|path| std::fs::read_to_string(path).ok());
            lock(&self.pushed).push(payload.expect("a payload"));
        }
        // The server is there once it was moved into its place.
        if line.contains(" shell mv ") {
            self.answer(
                "adb -s emulator-5554 shell sha256sum",
                true,
                &server::hash_line(),
            );
        }
        let answer = lock(&self.answers)
            .iter()
            .rev()
            .find(|(start, _)| line.starts_with(start.as_str()))
            .map(|(_, output)| output.clone())
            .ok_or_else(|| std::io::Error::other(format!("unexpected: {line}")));
        Box::pin(async move { answer })
    }

    fn start(&self, invocation: &Invocation) -> std::io::Result<Box<dyn Started>> {
        self.note(invocation);
        Ok(Box::new(FakeProcess {
            quit: Arc::clone(&self.quit),
            stopped: Arc::clone(&self.stopped),
        }))
    }

    fn connect(&self, invocation: &Invocation) -> std::io::Result<Connection> {
        self.note(invocation);
        let says = std::mem::take(&mut *lock(&self.helper_says));
        let (output, mut helper) = tokio::io::duplex(1024);
        let (input, asked) = tokio::io::duplex(1024);
        let knows = lock(&self.helper_knows).clone();
        // Stays connected, unless it has nothing to say.
        tokio::spawn(async move {
            if says.is_empty() {
                return;
            }
            let _ = tokio::io::AsyncWriteExt::write_all(&mut helper, &says).await;
            let mut asked = tokio::io::BufReader::new(asked).lines();
            while let Ok(Some(line)) = asked.next_line().await {
                let known = line.split_once(' ').and_then(|(number, question)| {
                    let (_, answer) = knows.iter().find(|(known, _)| *known == question)?;
                    Some(format!("{number} {answer}"))
                });
                if let Some(answer) = known {
                    let answer = wire::message(wire::DATA, &[answer.as_bytes()]);
                    let _ = tokio::io::AsyncWriteExt::write_all(&mut helper, &answer).await;
                }
            }
            std::future::pending::<()>().await;
        });
        Ok(Connection {
            input: Box::new(input),
            output: Box::new(output),
            process: Box::new(FakeProcess {
                quit: Arc::new(Mutex::new(Some("Killed\n".to_owned()))),
                stopped: Arc::default(),
            }),
        })
    }
}

struct FakeProcess {
    quit: Arc<Mutex<Option<String>>>,
    stopped: Arc<AtomicBool>,
}

impl Started for FakeProcess {
    fn exited(&mut self) -> Option<String> {
        lock(&self.quit).clone()
    }

    fn stop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        *lock(&self.quit) = Some(String::new());
    }
}

pub(super) fn all_tools() -> Tools {
    Tools {
        os: Os::MacOs,
        xcode: Some(PathBuf::from("/Xcode")),
        adb: Some(PathBuf::from("/sdk/adb")),
        emulator: Some(PathBuf::from("/sdk/emulator")),
        gpu: true,
        helpers: None,
    }
}

/// A Mac with everything installed: the recorded simulators and one AVD, which is shut down.
pub(super) fn machine() -> (Arc<FakeRunner>, DeviceHost) {
    let runner = Arc::new(FakeRunner::default());
    runner.answer("xcrun simctl list -j devices", true, SIMULATORS);
    runner.answer("emulator -list-avds", true, AVDS);
    runner.answer("adb devices -l", true, ADB_NONE);
    (Arc::clone(&runner), host(&runner, all_tools()))
}

pub(super) fn host(runner: &Arc<FakeRunner>, tools: Tools) -> DeviceHost {
    let runner: Arc<dyn Runner> = Arc::clone(runner) as Arc<dyn Runner>;
    DeviceHost::new(Arc::new(FakeFinder(tools)), runner)
}

pub(super) fn emulator_connects(runner: &FakeRunner, booted: bool) {
    runner.answer("adb devices -l", true, ADB_EMULATOR);
    runner.answer(
        "adb -s emulator-5554 emu avd name",
        true,
        "Medium_Phone_API_36.0\r\nOK\r\n",
    );
    let properties = if booted { "16\n1\nfalse\n" } else { "16\n\n" };
    runner.answer("adb -s emulator-5554 shell", true, properties);
}

pub(super) fn avd() -> HostDeviceId {
    HostDeviceId::Avd(AVD.to_owned())
}

pub(super) fn simulator(udid: &str) -> HostDeviceId {
    HostDeviceId::Simulator(udid.to_owned())
}

/// The recorded iPhone 18 Pro, shut down, and iPhone 17, booted.
pub(super) const IPHONE_18: &str = "6E960ACC-05AC-44C3-91BA-3FD43531174A";
pub(super) const IPHONE_17: &str = "CA9E02AB-8C52-4463-8481-9D644EE59071";

fn status(listing: &Listing, requirement: Requirement) -> (&ToolState, Option<&str>) {
    let status = listing
        .tools
        .iter()
        .find(|status| status.requirement == requirement)
        .expect("a status");
    (&status.state, status.fix)
}

#[tokio::test]
async fn every_tools_devices_are_in_one_list() {
    let (runner, host) = machine();
    runner.answer(
        "adb devices -l",
        true,
        include_str!("../fixtures/adb_devices_mixed.txt"),
    );
    runner.answer(
        "adb -s emulator-5554 emu avd name",
        true,
        "Medium_Phone_API_36.0\r\nOK\r\n",
    );
    runner.answer("adb -s emulator-5554 shell", true, "16\n1\nfalse\n");
    runner.answer("adb -s 38281FDJH00ABC shell", true, "15\n1\nfalse\n");
    let listing = host.list().await;
    assert!(listing.tools.iter().all(|t| t.state == ToolState::Ready));
    let count = |kind| listing.devices.iter().filter(|d| d.kind == kind).count();
    assert_eq!(count(DeviceKind::IosSimulator), 5);
    assert_eq!(count(DeviceKind::AndroidEmulator), 2);
    assert_eq!(count(DeviceKind::AndroidPhysical), 4);

    let get = |id: &str| {
        let id = id.parse().expect("an id");
        listing.devices.iter().find(|d| d.id == id).expect("listed")
    };
    let emulator = get("avd:Medium_Phone_API_36.0");
    assert_eq!(emulator.name, "Medium Phone API 36.0");
    assert_eq!(emulator.state, DeviceState::Booted);
    assert_eq!(emulator.serial.as_deref(), Some("emulator-5554"));
    // An emulator that does not say which AVD it is.
    assert_eq!(get("adb:emulator-5556").state, DeviceState::Booting);
    let phone = get("adb:38281FDJH00ABC");
    assert_eq!(phone.name, "Pixel 8");
    assert_eq!(phone.os_version.as_deref(), Some("15"));
    assert_eq!((phone.foldable, &phone.problem), (Some(false), &None));
    let locked = get("adb:R5CT10ABCDE");
    assert!(
        locked
            .problem
            .as_deref()
            .is_some_and(|p| p.contains("allow USB debugging"))
    );
}

#[tokio::test]
async fn a_machine_without_the_sdks_lists_nothing_and_says_what_to_install() {
    let runner = Arc::new(FakeRunner::default());
    let bare = Tools {
        xcode: None,
        adb: None,
        emulator: None,
        ..all_tools()
    };
    let listing = host(&runner, bare.clone()).list().await;
    assert_eq!(listing.devices, []);
    assert!(lock(&runner.ran).is_empty(), "nothing to run");
    for (requirement, fix) in [
        (Requirement::Xcode, "Install Xcode"),
        (
            Requirement::PlatformTools,
            "Install Android SDK Platform-Tools",
        ),
        (Requirement::Emulator, "Install the Android Emulator"),
    ] {
        assert_eq!(
            status(&listing, requirement),
            (&ToolState::Missing, Some(fix))
        );
    }

    let linux = Tools {
        os: Os::Linux,
        ..bare
    };
    let listing = host(&runner, linux).list().await;
    assert_eq!(
        status(&listing, Requirement::Xcode),
        (
            &ToolState::Unsupported,
            Some("iOS Simulators need a Mac with Xcode")
        )
    );
}

#[tokio::test]
async fn tools_with_no_devices_say_how_to_make_one() {
    let (runner, host) = machine();
    runner.answer("xcrun simctl list -j devices", true, r#"{"devices":{}}"#);
    runner.answer("emulator -list-avds", true, "");
    let listing = host.list().await;
    assert_eq!(listing.devices, []);
    assert_eq!(
        status(&listing, Requirement::Simulator).0,
        &ToolState::Missing
    );
    assert_eq!(
        status(&listing, Requirement::Avd),
        (&ToolState::Missing, Some("Create an AVD in Android Studio"))
    );
}

#[tokio::test]
async fn a_broken_tool_does_not_hide_the_others_devices() {
    let (runner, host) = machine();
    let licence = "You have not agreed to the Xcode license agreements.";
    runner.answer("xcrun simctl list -j devices", false, licence);
    let listing = host.list().await;
    assert_eq!(listing.devices.len(), 1);
    assert_eq!(
        status(&listing, Requirement::Xcode).0,
        &ToolState::Failed(licence.to_owned())
    );
    assert_eq!(
        host.boot(&simulator(IPHONE_18)).await,
        Err(Error::NotReady(licence.to_owned()))
    );
}

#[tokio::test]
async fn a_simulator_is_booted_once() {
    let (runner, host) = machine();
    runner.answer("xcrun simctl boot", true, "");
    let device = host.boot(&simulator(IPHONE_18)).await.expect("boots");
    assert_eq!(device.state, DeviceState::Booting);
    let running = host.boot(&simulator(IPHONE_17)).await.expect("runs");
    assert_eq!(running.state, DeviceState::Booted);
    assert_eq!(runner.changes(), [format!("xcrun simctl boot {IPHONE_18}")]);
}

#[tokio::test]
async fn a_simulator_someone_else_just_booted_is_not_a_failure() {
    let (runner, host) = machine();
    runner.answer(
        "xcrun simctl boot",
        false,
        "Unable to boot device in current state: Booted",
    );
    assert!(host.boot(&simulator(IPHONE_18)).await.is_ok());
    runner.answer("xcrun simctl boot", false, "No space left on device");
    assert_eq!(
        host.boot(&simulator(IPHONE_18)).await,
        Err(Error::Boot(
            "iPhone 18 Pro".to_owned(),
            "No space left on device".to_owned()
        ))
    );
}

#[tokio::test]
async fn attaching_to_a_simulator_waits_for_its_home_screen() {
    let (runner, host) = machine();
    runner.answer("xcrun simctl bootstatus", true, "Finished");
    let device = host.attach(&simulator(IPHONE_17)).await.expect("attaches");
    assert_eq!(device.name, "iPhone 17");
    assert_eq!(
        runner.changes(),
        [format!("xcrun simctl bootstatus {IPHONE_17}")]
    );
    assert_eq!(
        host.attach(&simulator(IPHONE_18)).await,
        Err(Error::NotRunning("iPhone 18 Pro".to_owned()))
    );
}

#[tokio::test]
async fn a_simulator_is_shut_down_only_while_it_runs() {
    let (runner, host) = machine();
    runner.answer("xcrun simctl shutdown", true, "");
    assert_eq!(host.shutdown(&simulator(IPHONE_17)).await, Ok(()));
    assert_eq!(host.shutdown(&simulator(IPHONE_18)).await, Ok(()));
    assert_eq!(
        runner.changes(),
        [format!("xcrun simctl shutdown {IPHONE_17}")]
    );
}

#[tokio::test(start_paused = true)]
async fn an_emulator_boots_without_a_window_attaches_and_shuts_down() {
    let (runner, host) = machine();
    let id = avd();
    let device = host.boot(&id).await.expect("boots");
    assert_eq!(device.state, DeviceState::Booting);
    // Not connected yet, and already known to be starting: a second call starts nothing.
    let again = host.boot(&id).await.expect("boots");
    assert_eq!(again.state, DeviceState::Booting);
    assert_eq!(
        runner.changes(),
        [format!(
            "emulator -avd {AVD} -no-window -no-boot-anim -gpu host"
        )]
    );

    emulator_connects(&runner, false);
    let (attached, ()) = tokio::join!(host.attach(&id), async {
        tokio::time::sleep(Duration::from_secs(20)).await;
        emulator_connects(&runner, true);
    });
    let attached = attached.expect("attaches");
    assert_eq!(attached.state, DeviceState::Booted);
    assert_eq!(attached.serial.as_deref(), Some("emulator-5554"));

    runner.answer("adb -s emulator-5554 emu kill", true, "OK");
    let (stopped, ()) = tokio::join!(host.shutdown(&id), async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        runner.answer("adb devices -l", true, ADB_NONE);
        // Still saving its state: the AVD cannot be started again yet.
        tokio::time::sleep(Duration::from_secs(5)).await;
        *lock(&runner.quit) = Some("INFO | bye".to_owned());
    });
    assert_eq!(stopped, Ok(()));
    let listing = host.list().await;
    let device = listing.devices.iter().find(|d| d.id == id).expect("listed");
    assert_eq!(
        (device.state, &device.problem),
        (DeviceState::Shutdown, &None)
    );
}

#[tokio::test]
async fn an_emulator_that_quits_while_starting_says_why() {
    let (runner, host) = machine();
    host.boot(&avd()).await.expect("starts");
    *lock(&runner.quit) = Some(
        "INFO         | Graphics backend: gfxstream\n\
         ERROR        | Not enough space to create userdata partition.\n"
            .to_owned(),
    );
    let why = "Not enough space to create userdata partition.";
    assert_eq!(
        host.attach(&avd()).await,
        Err(Error::Boot(
            "Medium Phone API 36.0".to_owned(),
            why.to_owned()
        ))
    );
    // It can be tried again.
    *lock(&runner.quit) = None;
    let device = host.boot(&avd()).await.expect("starts");
    assert_eq!((device.state, device.problem), (DeviceState::Booting, None));
}

#[tokio::test(start_paused = true)]
async fn an_emulator_that_never_finishes_starting_is_given_up_on() {
    let (runner, host) = machine();
    emulator_connects(&runner, false);
    let err = host.attach(&avd()).await.expect_err("times out");
    assert!(err.to_string().contains("still starting after 300 s"));
}

#[tokio::test]
async fn an_emulator_adb_does_not_see_yet_is_stopped_by_its_process() {
    let (runner, host) = machine();
    host.boot(&avd()).await.expect("starts");
    assert_eq!(host.shutdown(&avd()).await, Ok(()));
    assert!(runner.stopped.load(Ordering::SeqCst));
    let device = host.list().await.devices.pop().expect("listed");
    assert_eq!(device.problem, None, "stopped, not failed");
}

#[tokio::test]
async fn an_emulator_needs_adb_and_draws_in_software_without_a_gpu() {
    let (runner, _) = machine();
    let no_adb = Tools {
        adb: None,
        ..all_tools()
    };
    assert_eq!(
        host(&runner, no_adb).boot(&avd()).await,
        Err(Error::MissingTool("Install Android SDK Platform-Tools"))
    );
    let no_gpu = Tools {
        gpu: false,
        ..all_tools()
    };
    host(&runner, no_gpu).boot(&avd()).await.expect("starts");
    assert!(runner.changes()[0].ends_with("-gpu auto"));
}

#[tokio::test]
async fn a_phone_is_attached_to_but_never_powered() {
    let (runner, host) = machine();
    runner.answer(
        "adb devices -l",
        true,
        include_str!("../fixtures/adb_devices_mixed.txt"),
    );
    runner.answer("adb -s", false, "error");
    runner.answer("adb -s 38281FDJH00ABC shell", true, "15\n1\nfalse\n");
    let phone = HostDeviceId::Adb("38281FDJH00ABC".to_owned());
    let device = host.attach(&phone).await.expect("attaches");
    assert_eq!(device.serial.as_deref(), Some("38281FDJH00ABC"));
    let refused = Error::Physical("Pixel 8".to_owned());
    assert_eq!(host.boot(&phone).await, Err(refused.clone()));
    assert_eq!(host.shutdown(&phone).await, Err(refused));
    assert_eq!(runner.changes(), [""; 0]);

    let locked = HostDeviceId::Adb("R5CT10ABCDE".to_owned());
    assert!(matches!(
        host.attach(&locked).await,
        Err(Error::NotReady(why)) if why.contains("allow USB debugging")
    ));
    let gone = HostDeviceId::Adb("GONE".to_owned());
    assert_eq!(host.attach(&gone).await, Err(Error::NotFound(gone)));
}

/// A booted emulator whose server says it is ready.
fn emulator_with_server(runner: &FakeRunner) {
    emulator_connects(runner, true);
    runner.answer(
        "adb -s emulator-5554 shell sha256sum",
        false,
        "No such file",
    );
    runner.answer("adb -s emulator-5554 push", true, "");
    runner.answer("adb -s emulator-5554 shell mv", true, "");
    runner.answer("adb -s emulator-5554 shell for f in", true, "");
    *lock(&runner.helper_says) = wire::message(wire::READY, &[wire::VERSION.as_bytes()]);
}

#[tokio::test]
async fn the_server_is_pushed_once_for_its_version() {
    let (runner, host) = machine();
    emulator_with_server(&runner);
    let count = |what: &str| {
        lock(&runner.ran)
            .iter()
            .filter(|line| line.contains(what))
            .count()
    };
    let screen = host.open(&avd()).await.expect("opens");
    assert_eq!((count(" push "), count("app_process")), (1, 1));
    let ran = lock(&runner.ran).clone();
    let at = |what: &str| ran.iter().position(|line| line.contains(what));
    assert!(
        at(" shell mv ") < at("rm -f") && at("rm -f") < at("app_process"),
        "the old one goes after the new one came: {ran:?}"
    );
    let again = host.open(&avd()).await.expect("is open");
    assert!(Arc::ptr_eq(&screen, &again));
    assert_eq!((count(" push "), count("app_process")), (1, 1), "shared");

    // The next connection finds it there.
    drop((screen, again));
    *lock(&runner.helper_says) = wire::message(wire::READY, &[wire::VERSION.as_bytes()]);
    host.open(&avd()).await.expect("opens again");
    assert_eq!((count(" push "), count("app_process")), (1, 2));
}

#[tokio::test]
async fn a_helper_that_cannot_start_says_why() {
    let (runner, host) = machine();
    emulator_with_server(&runner);
    for (says, why) in [
        (Vec::new(), "Killed"),
        (
            wire::message(wire::FATAL, &[b"the device has no display"]),
            "the device has no display",
        ),
        (wire::message(wire::READY, &[b"0"]), "restart otd"),
    ] {
        *lock(&runner.helper_says) = says;
        let err = host.open(&avd()).await.expect_err("does not open");
        assert!(matches!(&err, Error::Screen(..)), "{err:?}");
        assert!(err.to_string().contains(why), "{err}");
    }
    assert!(matches!(
        machine().1.open(&avd()).await,
        Err(Error::NotRunning(_))
    ));
}

/// Several devices at once, against the real tools. Boots an iPhone and the first AVD and shuts both
/// down again.
#[tokio::test]
#[ignore = "boots a real iOS Simulator and Android emulator"]
async fn live_devices_boot_attach_and_shut_down() {
    let host = DeviceHost::system();
    let listing = host.list().await;
    println!("{listing:#?}");
    let pick = |kind| {
        listing
            .devices
            .iter()
            .find(|d| d.kind == kind && d.state == DeviceState::Shutdown)
            .map(|d| d.id.clone())
            .expect("a device that is shut down")
    };
    let cycle = async |id: HostDeviceId| {
        let begun = std::time::Instant::now();
        host.boot(&id).await.expect("boots");
        let device = host.attach(&id).await.expect("attaches");
        println!("{:?}: {device:?}", begun.elapsed());
        host.shutdown(&id).await.expect("shuts down");
        println!("{:?}: {id} is down", begun.elapsed());
    };
    tokio::join!(
        cycle(pick(DeviceKind::IosSimulator)),
        cycle(pick(DeviceKind::AndroidEmulator))
    );
}
