use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::controls::Change;
use crate::device::{DeviceId, DeviceKind};
use crate::helpers::HelperState;
use crate::input::Input;
use crate::machines::DeviceHosts;
use crate::run::{BoxFuture, Connection, Invocation, Output, Runner, Started};
use crate::screen::FrameSize;

fn target(name: &str) -> Target {
    Target::parse(name).expect("a machine")
}

fn id(text: &str) -> DeviceId {
    text.parse().expect("an id")
}

fn on<'a>(devices: &'a [HostDevice], machine: &str) -> Vec<&'a HostDevice> {
    let of = |device: &&HostDevice| device.machine.as_deref() == Some(machine);
    devices.iter().filter(of).collect()
}

/// Wait until `log` has a line that says `what`.
async fn logged(log: &Path, what: &str) {
    let found = async {
        loop {
            let text = std::fs::read_to_string(log).unwrap_or_default();
            if text.lines().any(|line| line == what) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let found = tokio::time::timeout(Duration::from_secs(10), found).await;
    assert!(found.is_ok(), "{what:?} was not logged");
}

/// Wait until the machine has its helpers, or stopped answering.
async fn settled(hosts: &DeviceHosts, name: &str) -> Reached {
    for _ in 0..400 {
        hosts.refresh().await;
        let machines = hosts.machines();
        let machine = machines.iter().find(|machine| machine.name == name);
        let reached = machine.expect("added").reached.clone();
        if matches!(reached, Reached::No(_)) {
            return reached;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Reached::Yes
}

#[test]
fn the_probes_answer_is_read() {
    let probe = Probe::parse(
        "Welcome to studio!\nos=Darwin\narch=arm64\nhome=/Users/me\nversion=macOS 27.2\n\
         xcode=/Applications/Xcode.app/Contents/Developer\nadb=alias adb=x\nemulator=\ngpu=yes\n\
         avd=Pixel_9\n avd.ini.displayname=Pixel 9\n target=android-36\n\nhelper=1.0-a/otd\n\
         helper=0.9-b/otd\nhelper=0.9-b/ot-device-server-0.dex\n",
    );
    assert_eq!(probe.system(), Some(Os::MacOs));
    assert_eq!(probe.version, "macOS 27.2");
    assert!(probe.adb.is_none() && probe.emulator.is_none());
    assert!(probe.gpu && !probe.marked);
    assert_eq!(probe.versions(Helper::Simulator), ["1.0-a", "0.9-b"]);
    assert_eq!(probe.versions(Helper::AndroidServer), ["0.9-b"]);
    let config = "avd.ini.displayname=Pixel 9\ntarget=android-36\n";
    assert_eq!(probe.avds, [("Pixel_9".to_owned(), config.to_owned())]);
}

/// Everything a device on this machine does, on one of another machine.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_device_on_another_machine_works_like_one_here() {
    let folder = tempfile::tempdir().expect("a folder");
    let log = folder.path().join("log");
    let hosts = DeviceHosts::fake(Some(log.clone()));
    hosts.add(&target("me@studio"), Vec::new()).expect("added");
    let listing = hosts.list().await;
    assert_eq!(on(&listing.devices, "me@studio").len(), 3);
    let here = listing.devices.iter().filter(|d| d.machine.is_none());
    assert_eq!(here.count(), 4, "this machine's are there too");

    let phone = id("ssh://me@studio/ios:FAKE-IPHONE-17");
    let device = hosts.attach(&phone).await.expect("attaches");
    assert_eq!(device.full_id(), phone);
    let screen = hosts.open(&phone).await.expect("opens");
    let size = FrameSize {
        width: 400,
        height: 900,
    };
    let mut viewer = screen.watch(size).expect("shows");
    let frame = viewer.frame().await.expect("a frame");
    assert_eq!((frame.width, frame.height), (390, 844));
    let tap = Input::Tap { x: 0.5, y: 0.5 };
    screen.send(&tap).await.expect("is tapped");
    logged(&log, "me@studio/FAKE-IPHONE-17 touch down 0.50000 0.50000").await;
    assert!(Arc::ptr_eq(&screen, &hosts.opened(&phone).expect("open")));

    let png = hosts.screenshot(&phone).await.expect("a picture");
    assert!(png.starts_with(b"\x89PNG"), "copied back whole");
    let push = Change::Push {
        app: "com.example.fake".to_owned(),
        payload: r#"{"aps":{"alert":"it's here"}}"#.to_owned(),
    };
    hosts.change(&phone, &push).await.expect("is sent");
    logged(
        &log,
        r#"me@studio/FAKE-IPHONE-17 push com.example.fake {"aps":{"alert":"it'shere"}}"#,
    )
    .await;
    assert!(
        !hosts
            .inspect(&phone)
            .await
            .expect("a tree")
            .elements
            .is_empty()
    );

    // An app is copied there first, so the tool gets another path.
    let app = folder.path().join("My App.app");
    std::fs::create_dir(&app).expect("a bundle");
    std::fs::write(app.join("Info.plist"), "x").expect("a file");
    hosts.install(&phone, &app).await.expect("installs");
    let text = std::fs::read_to_string(&log).expect("a log");
    let line = text.lines().find(|line| line.contains(" install "));
    let line = line.expect("installed");
    assert!(
        line.ends_with("/My App.app") && line.contains("ot-devices."),
        "{line}"
    );

    let avd = id("ssh://me@studio/avd:Pixel_9");
    let device = hosts.boot(&avd).await.expect("starts");
    assert_eq!(device.name, "Pixel 9 Pro Fold");
    hosts.attach(&avd).await.expect("attaches");
    hosts.fold(&avd, true).await.expect("folds");
    let screen = hosts.open(&avd).await.expect("opens");
    screen
        .watch(size)
        .expect("shows")
        .frame()
        .await
        .expect("a frame");
    hosts.shutdown(&avd).await.expect("stops");
    logged(&log, "me@studio/emulator-5554 shutdown").await;

    let gone = id("ssh://other/ios:A");
    let err = hosts.running(&gone).await.expect_err("is not added");
    assert_eq!(err, Error::NoMachine("other".to_owned()));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_that_goes_away_keeps_its_devices_offline_with_the_reason() {
    let hosts = DeviceHosts::fake(None);
    hosts.add(&target("attic"), Vec::new()).expect("added");
    let listing = hosts.list().await;
    assert!(on(&listing.devices, "attic").iter().all(|d| !d.offline));
    let Reached::No(why) = settled(&hosts, "attic").await else {
        panic!("still there");
    };
    assert!(why.contains("Connection refused"), "{why}");
    let listing = hosts.list().await;
    let devices = on(&listing.devices, "attic");
    assert_eq!(devices.len(), 3);
    for device in devices {
        assert!(device.offline && device.state == DeviceState::Shutdown);
        assert_eq!(device.problem.as_ref(), Some(&why));
    }
    let err = hosts.boot(&id("ssh://attic/avd:Pixel_9")).await;
    assert_eq!(err, Err(Error::Offline("attic".to_owned(), why)));

    // After a restart of otd: what was seen before shows until the machine answers, or does not.
    let seen = hosts.machines().remove(0).seen;
    let kept = serde_json::to_string(&seen).expect("is written");
    let seen = serde_json::from_str(&kept).expect("is read");
    let hosts = DeviceHosts::fake(None);
    hosts.add(&target("nowhere"), seen).expect("added");
    let listing = hosts.list().await;
    let devices = on(&listing.devices, "nowhere");
    assert_eq!(devices.len(), 3);
    assert!(devices.iter().all(|device| device.offline));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_test_has_a_line_for_each_thing_with_what_to_do() {
    let hosts = DeviceHosts::fake(None);
    let check = async |name| hosts.check(&target(name)).await.expect("checks");
    let mac = check("studio").await;
    assert!(
        mac.iter().all(|line| line.ok && line.fix.is_none()),
        "{mac:?}"
    );
    let labels: Vec<_> = mac.iter().map(|line| line.label).collect();
    assert_eq!(
        labels,
        [
            "SSH",
            "Operating system",
            "Xcode and simctl",
            "iOS Simulators",
            "Android SDK",
            "adb",
            "emulator",
            "Virtual devices",
        ]
    );
    let linux = check("linux-box").await;
    assert!(linux.iter().all(|line| !line.label.contains("Xcode")));
    for (name, detail, fix) in [
        ("locked", "did not accept a key", "ssh-copy-id locked"),
        ("nowhere:2222", "Connection refused", "allows remote login"),
    ] {
        let lines = check(name).await;
        let [line] = lines.as_slice() else {
            panic!("only SSH: {lines:?}");
        };
        assert!(!line.ok && line.detail.contains(detail), "{line:?}");
        let said = line.fix.as_deref().unwrap_or_default();
        assert!(said.contains(fix), "{line:?}");
    }
    assert!(hosts.machines().is_empty(), "a test adds nothing");
}

/// Runs what `ssh` would run there in a shell here, whose home folder is `home`.
struct ShellSsh {
    home: PathBuf,
    ran: Mutex<Vec<Vec<String>>>,
    at_once: AtomicUsize,
    most: AtomicUsize,
}

impl ShellSsh {
    fn there(&self, invocation: &Invocation) -> Invocation {
        lock(&self.ran).push(invocation.args.clone());
        let command = invocation.args.last().expect("a command").clone();
        Invocation {
            program: PathBuf::from("/bin/sh"),
            args: vec!["-c".to_owned(), command],
            env: vec![
                ("HOME".to_owned(), self.home.display().to_string()),
                ("ANDROID_HOME".to_owned(), String::new()),
                ("ANDROID_SDK_ROOT".to_owned(), String::new()),
            ],
            stdin: invocation.stdin.clone(),
        }
    }
}

impl Runner for ShellSsh {
    fn run<'a>(
        &'a self,
        invocation: &'a Invocation,
        limit: Duration,
    ) -> BoxFuture<'a, std::io::Result<Output>> {
        Box::pin(async move {
            let now = self.at_once.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(now, Ordering::SeqCst);
            let ran = crate::SystemRunner
                .run(&self.there(invocation), limit)
                .await;
            self.at_once.fetch_sub(1, Ordering::SeqCst);
            ran
        })
    }

    fn start(&self, invocation: &Invocation) -> std::io::Result<Box<dyn Started>> {
        crate::SystemRunner.start(&self.there(invocation))
    }

    fn connect(&self, invocation: &Invocation) -> std::io::Result<Connection> {
        crate::SystemRunner.connect(&self.there(invocation))
    }
}

fn shell_ssh(home: &Path) -> (Arc<ShellSsh>, SshRunner) {
    let shell = Arc::new(ShellSsh {
        home: home.to_owned(),
        ran: Mutex::default(),
        at_once: AtomicUsize::new(0),
        most: AtomicUsize::new(0),
    });
    let ssh = ot_ssh::Ssh::new("/tmp/ot").with_bin("ssh");
    let runner = SshRunner::new(
        Arc::clone(&shell) as Arc<dyn Runner>,
        ssh,
        target("me@studio"),
    );
    (shell, runner)
}

#[cfg(unix)]
fn executable(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("is made");
    std::fs::write(path, text).expect("is written");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("runs");
}

/// The scripts themselves, in a real shell.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_probe_finds_the_sdk_and_the_helpers_go_into_a_folder_of_their_version() {
    let there = tempfile::tempdir().expect("a home");
    let home = there.path();
    let adb = home.join("Android/Sdk/platform-tools/adb");
    executable(&adb, "#!/bin/sh\nexit 0\n");
    let avds = home.join(".android/avd");
    std::fs::create_dir_all(avds.join("Pixel.avd")).expect("is made");
    std::fs::write(avds.join("Pixel.ini"), "target=android-36\n").expect("is written");
    std::fs::write(avds.join("Pixel.avd/config.ini"), "hw.sensor.hinge=yes").expect("is written");

    let program = home.join("this-otd");
    std::fs::write(&program, "the helper").expect("is written");
    let (shell, runner) = shell_ssh(home);
    let source = HelperSource::made_up(program);
    let host = RemoteHost::new(runner, source, Vec::new());
    host.look(PROBE_AGE).await.expect("answers");
    let tools = host.finder.tools();
    assert_eq!(tools.adb.as_deref(), Some(adb.as_path()));
    assert_eq!(
        host.finder.avd_config("Pixel").as_deref(),
        Some("hw.sensor.hinge=yes\n")
    );
    let helpers = tools.helpers.expect("another machine");
    assert!(helpers.simulator.is_err() && !helpers.server.exists());

    // Whether this computer has Xcode does not matter to the test.
    if let Some(probe) = &mut *lock(&host.finder.probe) {
        probe.xcode = Some(PathBuf::from("/Xcode"));
    }
    host.install().await;
    let helpers = host.finder.tools().helpers.expect("another machine");
    let put = helpers.simulator.expect("is there");
    assert_eq!(
        std::fs::read_to_string(&put).expect("is read"),
        "the helper"
    );
    assert_eq!(
        std::fs::read(&helpers.server).expect("is read"),
        server::SERVER
    );
    let folder = put.parent().expect("a folder");
    assert_eq!(folder.parent(), Some(home.join(FOLDER).as_path()));
    let name = folder.file_name().expect("a name").to_string_lossy();
    assert!(name.starts_with("1.0.0-") && name.len() == 18, "{name}");
    let files = std::fs::read_dir(folder).expect("is read").count();
    assert_eq!(files, 3, "the two and the mark");

    // The next look finds them, so nothing is copied twice.
    let probe = host.probe().await.expect("answers");
    assert!(probe.has(Helper::Simulator, &name) && probe.has(Helper::AndroidServer, &name));
    assert!(probe.marked);
    let ran = lock(&shell.ran).clone();
    for args in &ran {
        let line = args.join(" ");
        assert!(line.contains("BatchMode=yes"), "never asks: {line}");
        assert!(
            line.contains("ControlPath=/tmp/ot/%C"),
            "one connection: {line}"
        );
        assert_eq!(args[args.len() - 2], "me@studio");
    }
}

/// A Mac this otd's own program does not run on gets the one in the published archive.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_of_another_system_gets_the_helper_from_the_release() {
    let there = tempfile::tempdir().expect("a home");
    let release = tempfile::tempdir().expect("a release");
    let stage = tempfile::tempdir().expect("a folder");
    for name in ["otd", "ot", "ot-mcp"] {
        std::fs::write(stage.path().join(name), format!("the released {name}")).expect("written");
    }
    let archive = "ot-cli-0.1.24-macos-x86_64.tar.gz";
    let packed = std::process::Command::new("tar")
        .arg("czf")
        .arg(release.path().join(archive))
        .arg("-C")
        .arg(stage.path())
        .args(["otd", "ot", "ot-mcp"])
        .status();
    assert!(packed.expect("tar runs").success());
    let bytes = std::fs::read(release.path().join(archive)).expect("is read");
    let sums = format!("{}  {archive}\n", hex(&Sha256::digest(bytes)));
    std::fs::write(release.path().join("SHA256SUMS"), sums).expect("is written");

    let source = HelperSource {
        release: Some(ReleaseSource::Dir(release.path().to_owned())),
        ..HelperSource::new("0.1.24", None, "me".to_owned())
    };
    let host = RemoteHost::new(shell_ssh(there.path()).1, source, Vec::new());
    let probe = |os: &str, arch: &str| Probe {
        os: os.to_owned(),
        arch: arch.to_owned(),
        ..Probe::default()
    };
    let folder = there.path().join(FOLDER);

    // The release has no archive for this one.
    let refused = host.put_simulator_helper(&probe("Darwin", "arm64")).await;
    assert_eq!(
        refused.expect_err("no build"),
        "otd's helper could not be put on me@studio: OpenThrottle 0.1.24 has no build for macOS \
         (arm64) yet, so nothing was installed"
    );
    assert!(!folder.exists());

    let put = host.put_simulator_helper(&probe("Darwin", "x86_64")).await;
    put.expect("is put there");
    let pin = lock(&host.finder.folder).clone();
    let helper = std::fs::read_to_string(folder.join(&pin).join("otd"));
    assert_eq!(helper.expect("is there"), "the released otd");
    let files = std::fs::read_dir(folder.join(&pin)).expect("is read");
    assert_eq!(files.count(), 2, "it and the mark");
}

/// An otd that was updated, on a machine that has what it and another otd put there before.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_new_version_replaces_the_old_one_once_it_is_there() {
    let there = tempfile::tempdir().expect("a home");
    let home = there.path();
    executable(&home.join("Android/Sdk/platform-tools/adb"), "#!/bin/sh\n");
    let folder = home.join(FOLDER);
    let old_server = "ot-device-server-0123456789ab.dex";
    for (version, mark) in [
        ("0.8.0-a", None),
        ("0.9.0-b", Some(".used-by-me")),
        ("0.9.5-c", Some(".used-by-another")),
    ] {
        let version = folder.join(version);
        executable(&version.join("otd"), "old");
        executable(&version.join(old_server), "old");
        if let Some(mark) = mark {
            std::fs::write(version.join(mark), "").expect("is marked");
        }
    }
    std::fs::create_dir(folder.join("run")).expect("the logs");
    let folders = || {
        let entries = std::fs::read_dir(&folder).expect("is read").flatten();
        let names = entries.map(|entry| entry.file_name().to_string_lossy().into_owned());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    };

    let program = home.join("this-otd");
    let start = async |program: &Path| {
        let source = HelperSource {
            made_up: true,
            ..HelperSource::new("1.0.0", Some(program.to_owned()), "me".to_owned())
        };
        let host = RemoteHost::new(shell_ssh(home).1, source, Vec::new());
        host.look(PROBE_AGE).await.expect("answers");
        if let Some(probe) = &mut *lock(&host.finder.probe) {
            probe.xcode = Some(PathBuf::from("/Xcode"));
        }
        host
    };
    let states = |host: &RemoteHost| {
        let probe = lock(&host.finder.probe).clone().expect("was looked at");
        let pin = lock(&host.finder.folder).clone();
        [Helper::AndroidServer, Helper::Simulator].map(|helper| {
            standing(
                &probe.versions(helper),
                &pin,
                host.finder.progress.of(&helper),
            )
            .1
        })
    };

    // The simulator helper cannot be copied: its old versions stay, the server's do not.
    let host = start(&program).await;
    assert_eq!(states(&host), [HelperState::Stale, HelperState::Stale]);
    host.install().await;
    let [server, HelperState::Failed(why)] = states(&host) else {
        panic!("{:?}", states(&host));
    };
    assert_eq!(server, HelperState::Current);
    assert!(why.contains("could not be put on me@studio"), "{why}");
    assert!(folder.join("0.9.0-b/otd").exists());
    assert!(!folder.join("0.9.0-b").join(old_server).exists());
    assert_eq!(folders()[..3], ["0.8.0-a", "0.9.0-b", "0.9.5-c"]);
    assert_eq!(host.preparing(), None);

    // Tried again, it works, and only the other otd's folder is left.
    std::fs::write(&program, "new").expect("is written");
    let host = start(&program).await;
    host.install().await;
    assert_eq!(states(&host), [HelperState::Current, HelperState::Current]);
    let pin = lock(&host.finder.folder).clone();
    assert_eq!(folders(), ["0.9.5-c", &pin, "run"]);
    assert!(folder.join("0.9.5-c/otd").exists());
    assert!(folder.join("0.9.5-c").join(old_server).exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn every_machine_says_its_versions_and_a_stale_helper_can_be_updated() {
    let hosts = DeviceHosts::fake(None);
    for name in ["me@studio", "linux-box", "nowhere"] {
        hosts.add(&target(name), Vec::new()).expect("added");
    }
    let versions = hosts.versions().await;
    let names: Vec<_> = versions.iter().map(|v| v.machine.as_deref()).collect();
    assert_eq!(
        names,
        [None, Some("me@studio"), Some("linux-box"), Some("nowhere")]
    );
    let tools = |at: usize| -> Vec<_> {
        let tools = versions[at].tools.iter();
        tools
            .map(|tool| (tool.name, tool.version.as_deref().unwrap_or_default()))
            .collect()
    };
    let all = [
        ("Xcode", "27.3 (27C47)"),
        ("simctl", "1215.3"),
        ("Android platform-tools", "36.0.2-14143358"),
        ("Android Emulator", "36.5.10.0"),
    ];
    assert_eq!(tools(0), all);
    assert_eq!(tools(1), all);
    assert_eq!(tools(2), all[2..], "Linux has no Xcode");
    assert!(versions[3].problem.is_some() && versions[3].tools.is_empty());

    // Looking installs nothing.
    let states = |of: &MachineVersions| -> Vec<_> {
        let helpers = of.helpers.iter();
        helpers
            .map(|helper| (helper.helper, helper.state.clone()))
            .collect()
    };
    let missing = |helper| (helper, HelperState::Missing);
    let current = |helper| (helper, HelperState::Current);
    let both = [Helper::AndroidServer, Helper::Simulator];
    assert_eq!(states(&versions[1]), both.map(missing));
    let studio = Some("me@studio");
    hosts
        .update_helper(studio, Helper::Simulator, None)
        .await
        .expect("installs");
    assert_eq!(states(&hosts.versions().await[1]), both.map(current));

    // The phone here has the server of an older otd.
    let phone = versions[0].helpers.last().expect("the phone's");
    let (id, name) = phone.device.clone().expect("on a device");
    assert_eq!(
        (phone.state.clone(), &*name),
        (HelperState::Stale, "Pixel 8")
    );
    assert_eq!(phone.installed.as_deref(), Some("5e1f0a9c5e1f"));
    hosts
        .update_helper(None, Helper::AndroidServer, Some(&id))
        .await
        .expect("updates");
    let versions = hosts.versions().await;
    let phone = versions[0].helpers.last().expect("the phone's");
    assert_eq!(phone.state, HelperState::Current);
    assert_eq!(phone.installed.as_ref(), Some(&phone.wanted));

    let gone = hosts.update_helper(Some("other"), Helper::Simulator, None);
    assert_eq!(gone.await, Err(Error::NoMachine("other".to_owned())));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn commands_files_and_processes_there_survive_any_character() {
    let there = tempfile::tempdir().expect("a home");
    let (shell, runner) = shell_ssh(there.path());
    let limit = Duration::from_secs(20);
    let odd = "a b's \"$HOME\" `x` ; \\ *\n#é";
    let mut print = Invocation {
        program: PathBuf::from("/bin/sh"),
        args: ["-c", "printf '%s|%s' \"$1\" \"$ODD\"", "sh", odd]
            .map(str::to_owned)
            .into(),
        env: vec![("ODD".to_owned(), odd.to_owned())],
        stdin: None,
    };
    let output = runner.run(&print, limit).await.expect("runs");
    assert_eq!(output.stdout, format!("{odd}|{odd}"));
    print.args = ["-c", "echo no >&2; exit 3"].map(str::to_owned).into();
    let output = runner.run(&print, limit).await.expect("runs");
    assert_eq!((output.success, output.code), (false, Some(3)));
    print.args = ["-c", "echo gone away >&2; exit 255"]
        .map(str::to_owned)
        .into();
    let err = runner.run(&print, limit).await.expect_err("is ssh's own");
    assert!(err.to_string().contains("gone away"), "{err}");
    assert!(
        runner
            .take_failure()
            .is_some_and(|why| why.contains("gone away"))
    );

    let bytes: Vec<u8> = (0..=255).cycle().take(70_000).collect();
    let file = runner.file("it's.bin", &bytes).await.expect("is copied");
    let path = PathBuf::from(&file.path);
    assert_eq!(std::fs::read(&path).expect("is there"), bytes);
    assert_eq!(runner.read(&file).await.expect("comes back"), bytes);
    drop(file);
    let begun = Instant::now();
    // The folder goes after the file in it, so wait for the folder.
    let folder = path.parent().expect("a folder");
    while folder.exists() && begun.elapsed() < limit {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!folder.exists(), "is cleaned up");

    // A process says why it quit, and can be stopped.
    print.args = ["-c", "echo 'ERROR | no space'; exit 1"]
        .map(str::to_owned)
        .into();
    let mut quit = runner.start(&print).expect("starts");
    print.args = ["-c", "exec sleep 30"].map(str::to_owned).into();
    let mut runs = runner.start(&print).expect("starts");
    let said = loop {
        if let Some(said) = quit.exited() {
            break said;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(said.trim(), "ERROR | no space");
    assert_eq!(runs.exited(), None);
    runs.stop();
    let begun = Instant::now();
    while runs.exited().is_none() {
        assert!(begun.elapsed() < limit, "still runs");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Ten sessions are all a connection has.
    print.args = ["-c", "sleep 0.05"].map(str::to_owned).into();
    futures_util::future::join_all((0..12).map(|_| runner.run(&print, limit))).await;
    assert!(shell.most.load(Ordering::SeqCst) <= 5);
}

#[test]
fn a_machine_that_was_never_reached_has_nothing_to_show() {
    let (_, runner) = shell_ssh(Path::new("/"));
    let source = HelperSource::made_up(PathBuf::new());
    let host = RemoteHost::new(runner, source, Vec::new());
    assert_eq!(host.reached(), Reached::Unknown);
    assert!(host.devices().is_empty());
    let phone = HostDevice {
        id: "ios:A".parse().expect("an id"),
        machine: None,
        offline: false,
        name: "iPhone".to_owned(),
        kind: DeviceKind::IosSimulator,
        os_version: None,
        state: DeviceState::Booted,
        foldable: None,
        serial: None,
        problem: None,
    };
    lock(&host.standing).seen = vec![phone];
    let shown = host.devices().remove(0);
    assert!(shown.offline && shown.problem.is_some_and(|why| why.contains("connecting")));
}

/// A real machine: `OT_DEVICE_SSH_HOST` names it, `OT_DEVICE_HELPER` is an `otd` that runs there and
/// `OT_DEVICE_UDID` a simulator it has. Boots that simulator, uses it and shuts it down.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Mac over SSH with a simulator"]
async fn a_real_machine_over_ssh_works() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    let host = target(&var("OT_DEVICE_SSH_HOST"));
    let link = crate::machines::Link {
        runner: Arc::new(crate::run::SystemRunner),
        ssh: Arc::new(crate::ssh::system_ssh),
        source: HelperSource::new(
            "test",
            Some(PathBuf::from(var("OT_DEVICE_HELPER"))),
            "test".to_owned(),
        ),
    };
    let hosts = DeviceHosts::new(DeviceHost::system(), link);
    for check in hosts.check(&host).await.expect("has an ssh") {
        println!("{check:?}");
    }
    hosts.add(&host, Vec::new()).expect("added");
    let began = Instant::now();
    let phone = id(&format!(
        "ssh://{}/ios:{}",
        host.display(),
        var("OT_DEVICE_UDID")
    ));
    hosts.boot(&phone).await.expect("starts");
    hosts.attach(&phone).await.expect("is ready");
    println!("ready after {:?}", began.elapsed());
    let screen = hosts.open(&phone).await.expect("opens");
    let size = FrameSize {
        width: 460,
        height: 1000,
    };
    let mut viewer = screen.watch(size).expect("shows");
    let frame = viewer.frame().await.expect("a frame");
    println!(
        "a frame of {} x {} after {:?}",
        frame.width,
        frame.height,
        began.elapsed()
    );
    // A drag makes the home screen move.
    let began = Instant::now();
    let drag = |phase, x| Input::Touch { phase, x, y: 0.5 };
    screen
        .send(&drag(crate::input::TouchPhase::Down, 0.8))
        .await
        .expect("touches");
    let mut frames = 0;
    for step in 0..20 {
        let x = 0.8 - f64::from(step) * 0.03;
        screen
            .send(&drag(crate::input::TouchPhase::Move, x))
            .await
            .expect("moves");
        let next = tokio::time::timeout(Duration::from_millis(100), viewer.frame()).await;
        frames += u32::from(next.is_ok());
    }
    screen
        .send(&drag(crate::input::TouchPhase::Up, 0.2))
        .await
        .expect("lets go");
    println!("{frames} frames in 20 steps, {:?}", began.elapsed());
    assert!(frames > 0, "the screen did not move");
    let png = hosts.screenshot(&phone).await.expect("a picture");
    assert!(png.starts_with(b"\x89PNG"));
    let elements = hosts.inspect(&phone).await.expect("a tree").elements.len();
    println!("a picture of {} bytes, {elements} elements", png.len());
    drop((viewer, screen));
    hosts.shutdown(&phone).await.expect("stops");
}
