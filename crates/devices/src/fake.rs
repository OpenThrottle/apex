//! Made-up devices for tests and the verification sandbox (`otd --devices fake`): two iPhones, a
//! foldable Android emulator and a phone. Only the tools are fake: they answer as `simctl`, `adb`, `emulator`
//! and the helpers do, so everything above [`Finder`] and [`Runner`] is the real code.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream};

use crate::controls::{android, ios};
use crate::discover::{Finder, Os, Tools};
use crate::host::DeviceHost;
use crate::machines::Link;
use crate::remote::{HelperSource, PROBE_MARK};
use crate::run::{BoxFuture, Connection, Invocation, Output, Runner, Started, SystemRunner};
use crate::simlock::{PoolAddress, PoolToken};
use crate::ssh::FOLDER;
use crate::{server, wire};

const IPHONE: &str = "FAKE-IPHONE-17";
pub(crate) const IPHONE_PRO: &str = "FAKE-IPHONE-17-PRO";
const AVD: &str = "Pixel_9";
pub(crate) const AVD_SERIAL: &str = "emulator-5554";
const AVD_CONFIG: &str =
    "avd.ini.displayname=Pixel 9 Pro Fold\ntarget=android-36\nhw.sensor.hinge=yes\n";
const PHONE: &str = "FAKEPHONE";
/// Eight digits of the hash of the server an older otd left on [`PHONE`].
const OLD: &str = "5e1f0a9c";
/// The app in front on every device, and its process on a simulator.
const APP: &str = "com.example.fake";
const APP_PID: i32 = 4242;
/// What is on [`SCREEN`], in its pixels: what it is on iOS and on Android, what it says, and its frame.
const ELEMENTS: [(&str, &str, &str, [u32; 4]); 11] = [
    (
        "AXApplication",
        "android.widget.FrameLayout",
        "Fake device",
        [0, 0, 390, 844],
    ),
    (
        "AXStaticText",
        "android.widget.TextView",
        "9:41",
        [124, 126, 150, 70],
    ),
    (
        "AXStaticText",
        "android.widget.TextView",
        "Fake device",
        [142, 212, 109, 22],
    ),
    (
        "AXButton",
        "android.widget.Button",
        "Red",
        [30, 470, 64, 64],
    ),
    (
        "AXButton",
        "android.widget.Button",
        "Yellow",
        [117, 470, 64, 64],
    ),
    (
        "AXButton",
        "android.widget.Button",
        "Green",
        [204, 470, 64, 64],
    ),
    (
        "AXButton",
        "android.widget.Button",
        "Blue",
        [291, 470, 64, 64],
    ),
    (
        "AXButton",
        "android.widget.Button",
        "Purple",
        [30, 570, 64, 64],
    ),
    (
        "AXButton",
        "android.widget.Button",
        "Orange",
        [117, 570, 64, 64],
    ),
    (
        "AXButton",
        "android.widget.Button",
        "Mint",
        [204, 570, 64, 64],
    ),
    (
        "AXButton",
        "android.widget.Button",
        "Pink",
        [291, 570, 64, 64],
    ),
];

/// What every device shows, 390 × 844.
pub(crate) const SCREEN: &[u8] = include_bytes!("fixtures/fake_screen.jpg");
pub(crate) const SCREEN_SIZE: (u32, u32) = (390, 844);
pub(crate) const SCREENSHOT: &[u8] = include_bytes!("fixtures/fake_screen.png");
/// The same on a device turned a quarter.
const TURNED_SCREEN: &[u8] = include_bytes!("fixtures/fake_screen_turned.jpg");
pub(crate) const FRAME_EVERY: Duration = Duration::from_millis(25);

impl DeviceHost {
    /// Made-up devices. The iPhone 17 and the phone run; the iPhone 17 Pro and the foldable emulator
    /// are shut down. Each start and stop, each command a device's helper gets, each frame it sends
    /// and the end of its connection (`disconnected`) is a line in `log`: `<simulator UDID or adb serial>
    /// <what>`.
    #[must_use]
    pub fn fake(log: Option<PathBuf>) -> Self {
        Self::fake_with(log, true)
    }

    /// The same on a machine with no Android SDK (`otd --devices fake-no-android`): the two iPhones
    /// only.
    #[must_use]
    pub fn fake_without_android(log: Option<PathBuf>) -> Self {
        Self::fake_with(log, false)
    }

    fn fake_with(log: Option<PathBuf>, android: bool) -> Self {
        let fake = Arc::new(Fake {
            on: Mutex::new([IPHONE, PHONE].into()),
            set: Mutex::default(),
            log: log.map(|path| (path, Mutex::new(()))),
            machine: String::new(),
        });
        let finder = Arc::new(FakeFinder { android });
        Self::new(finder, Arc::new(FakeRunner(fake))).with_helper(PathBuf::from("otd"))
    }
}

struct FakeFinder {
    /// The Android SDK is installed.
    android: bool,
}

impl Finder for FakeFinder {
    fn tools(&self) -> Tools {
        Tools {
            os: Os::MacOs,
            xcode: Some(PathBuf::from("/fake/Xcode")),
            adb: self.android.then(|| PathBuf::from("/fake/adb")),
            emulator: self.android.then(|| PathBuf::from("/fake/emulator")),
            gpu: true,
            helpers: None,
        }
    }

    fn avd_config(&self, _: &str) -> Option<String> {
        Some(AVD_CONFIG.to_owned())
    }
}

pub(crate) struct Fake {
    /// The devices that run, by UDID or serial.
    on: Mutex<BTreeSet<&'static str>>,
    /// What was changed about a device: by its UDID or serial and the setting's name.
    set: Mutex<BTreeMap<(String, String), String>>,
    log: Option<(PathBuf, Mutex<()>)>,
    /// The machine over SSH it is on; empty for this one. Its lines in the log start with
    /// `<machine>/`.
    machine: String,
}

impl Fake {
    /// Another machine, or the machine of a pool's devices, with nothing that runs.
    fn of(machine: &str, log: Option<PathBuf>) -> Self {
        Self {
            on: Mutex::default(),
            set: Mutex::default(),
            log: log.map(|path| (path, Mutex::new(()))),
            machine: machine.to_owned(),
        }
    }

    fn turn_quietly(&self, id: &'static str) {
        self.on().insert(id);
    }

    fn on(&self) -> MutexGuard<'_, BTreeSet<&'static str>> {
        self.on.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_on(&self, id: &str) -> bool {
        self.on().contains(id)
    }

    fn turn(&self, id: &str, on: bool) {
        let Some(id) = [IPHONE, IPHONE_PRO, AVD_SERIAL]
            .into_iter()
            .find(|known| *known == id)
        else {
            return;
        };
        if on {
            self.on().insert(id);
        } else {
            self.on().remove(id);
        }
        self.note(id, if on { "boot" } else { "shutdown" });
    }

    /// A setting as it was changed last, else `first`.
    fn get(&self, id: &str, name: &str, first: &str) -> String {
        let set = self.set.lock().unwrap_or_else(PoisonError::into_inner);
        let value = set.get(&(id.to_owned(), name.to_owned()));
        value.map_or_else(|| first.to_owned(), Clone::clone)
    }

    fn put(&self, id: &str, name: &str, value: &str) {
        let mut set = self.set.lock().unwrap_or_else(PoisonError::into_inner);
        set.insert((id.to_owned(), name.to_owned()), value.to_owned());
    }

    /// What a simulator's `simctl` prints about its settings. A change is a line in the log.
    fn simulator(&self, args: &[&str]) -> Option<String> {
        let nothing = Some(String::new());
        match args {
            ["ui", id, option] => Some(match *option {
                "appearance" => self.get(id, option, "light"),
                "content_size" => self.get(id, option, "large"),
                _ => self.get(id, option, "disabled"),
            }),
            ["ui", id, option, value] => {
                self.put(id, option, value);
                self.note(id, &args[2..].join(" "));
                nothing
            }
            ["spawn", id, "launchctl", "list"] => Some(format!(
                "{APP_PID}\t0\tUIKitApplication:{APP}[1234][rb-legacy]\n{}\t0\tcom.apple.VoiceOverTouch\n",
                self.get(id, "voiceover", "-")
            )),
            ["spawn", id, "launchctl", verb, _] => {
                self.put(id, "voiceover", if *verb == "start" { "77" } else { "-" });
                self.note(id, &format!("voiceover {verb}"));
                nothing
            }
            ["privacy" | "location", id, ..] => {
                self.note(id, &format!("{} {}", args[0], args[2..].join(" ")));
                nothing
            }
            ["launch", id, app] => {
                self.note(id, &format!("launch {app}"));
                nothing
            }
            ["install", id, path] => {
                self.note(id, &format!("install {path}"));
                nothing
            }
            ["push", id, app, file] => {
                let payload = std::fs::read_to_string(file).unwrap_or_default();
                let payload: String = payload.split_whitespace().collect();
                self.note(id, &format!("push {app} {payload}"));
                nothing
            }
            _ => None,
        }
    }

    /// What an Android device's shell prints for one of the scripts in [`android`]: each command in
    /// turn, as far as they are known here. A change is a line in the log.
    fn shell(&self, id: &str, script: &str) -> String {
        if script == android::INSPECT {
            let mut tree = "Physical size: 390x844\n<hierarchy rotation=\"0\">".to_owned();
            for (index, (_, class, label, [x, y, w, h])) in ELEMENTS.iter().enumerate() {
                let end = if index == 0 { "" } else { " /" };
                tree += &format!(
                    "<node text=\"{label}\" class=\"{class}\" package=\"{APP}\" bounds=\"[{x},{y}][{},{}]\"{end}>",
                    x + w,
                    y + h
                );
            }
            return tree + "</node></hierarchy>";
        }
        if script == android::READ {
            let on = |name, first| self.get(id, name, first);
            let answers = [
                format!("Night mode: {}", on("night", "no")),
                on("font_scale", "1.0"),
                on("debug.layout", "false"),
                on("show_touches", "0"),
                on("accelerometer_rotation", "1"),
                on("user_rotation", "0"),
                on("wifi", "1"),
                on("data", "1"),
                "true".to_owned(),
                format!("{}d", on("airplane-mode", "disable")),
                format!("topResumedActivity=ActivityRecord{{1 u0 {APP}/.Main t1}}"),
            ];
            return answers.join("\n@\n") + "\n@\n";
        }
        if script.starts_with("dumpsys package") {
            let mut dump = "runtime permissions:\n".to_owned();
            for name in ["CAMERA", "ACCESS_FINE_LOCATION", "POST_NOTIFICATIONS"] {
                let name = format!("android.permission.{name}");
                let granted = self.get(id, &name, "false");
                dump += &format!("  {name}: granted={granted}, flags=[ ]\n");
            }
            return dump;
        }
        if let Some((_, rest)) = script.split_once("category.LAUNCHER ") {
            let app = rest.split(' ').next().unwrap_or_default();
            self.note(id, &format!("launch {app}"));
            return format!("Starting: Intent {{ cmp={app}/.Main }}\n");
        }
        if script.starts_with("sha256sum") {
            let there = self.get(id, "server", if id == PHONE { "old" } else { "" });
            let old = format!(
                "{}  /ot-device-server-{}.dex\n",
                OLD.repeat(8),
                &OLD.repeat(2)[..12]
            );
            return match there.as_str() {
                "new" => server::hash_line(),
                "both" => server::hash_line() + &old,
                "old" => old,
                _ => String::new(),
            };
        }
        if script.starts_with("mv ") {
            let there = self.shell(id, "sha256sum");
            self.put(id, "server", if there.is_empty() { "new" } else { "both" });
            return String::new();
        }
        if script.starts_with("for f in ") {
            self.put(id, "server", "new");
            return String::new();
        }
        for command in script.split(" && ") {
            let words: Vec<&str> = command.split_whitespace().collect();
            match words[..] {
                ["cmd", "uimode", name, value]
                | ["cmd", "connectivity", name, value]
                | ["setprop", name, value]
                | ["settings", "put", _, name, value] => self.put(id, name, value),
                ["svc", name, verb] => {
                    self.put(id, name, if verb == "enable" { "1" } else { "0" });
                }
                ["pm", verb @ ("grant" | "revoke"), _, name] => {
                    self.put(id, name, if verb == "grant" { "true" } else { "false" });
                }
                // Putting the server in place, and what follows a change.
                _ => continue,
            }
            self.note(id, command);
        }
        String::new()
    }

    pub(crate) fn note(&self, id: &str, what: &str) {
        let Some((path, writing)) = &self.log else {
            return;
        };
        let id = if self.machine.is_empty() {
            id.to_owned()
        } else {
            format!("{}/{id}", self.machine)
        };
        let _writing = writing.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut file| file.write_all(format!("{id} {what}\n").as_bytes()));
    }

    /// What a command prints.
    pub(crate) fn answer(&self, args: &[&str]) -> std::io::Result<String> {
        Ok(match args {
            ["simctl", "list", ..] => {
                let state = |id| if self.is_on(id) { "Booted" } else { "Shutdown" };
                format!(
                    r#"{{"devices":{{"com.apple.CoreSimulator.SimRuntime.iOS-27-3":[
                    {{"udid":"{IPHONE}","name":"iPhone 17","state":"{}","isAvailable":true}},
                    {{"udid":"{IPHONE_PRO}","name":"iPhone 17 Pro","state":"{}","isAvailable":true}}]}}}}"#,
                    state(IPHONE),
                    state(IPHONE_PRO)
                )
            }
            ["simctl", "--version"] => {
                "@(#)PROGRAM:simctl  PROJECT:CoreSimulator-1215.3\n".to_owned()
            }
            ["version"] => {
                "Android Debug Bridge version 1.0.41\nVersion 36.0.2-14143358\n".to_owned()
            }
            // Xcode and the emulator are asked with the same word, and each reads its own line.
            ["-version"] => "Xcode 27.3\nBuild version 27C47\n\
                 Android emulator version 36.5.10.0 (build_id 13402964) (CL:N/A)\n"
                .to_owned(),
            ["simctl", "boot", id] => {
                self.turn(id, true);
                String::new()
            }
            ["simctl", "shutdown", id] => {
                self.turn(id, false);
                String::new()
            }
            ["simctl", "io", _, "screenshot", _, path] => {
                std::fs::write(path, SCREENSHOT)?;
                String::new()
            }
            ["simctl", rest @ ..] => self.simulator(rest).unwrap_or_default(),
            ["-list-avds"] => format!("{AVD}\n"),
            ["devices", "-l"] => {
                let mut lines = "List of devices attached\n".to_owned();
                if self.is_on(AVD_SERIAL) {
                    lines += &format!("{AVD_SERIAL} device product:fake model:sdk_gphone64\n");
                }
                // The phone is plugged into this machine.
                if self.machine.is_empty() {
                    lines += &format!("{PHONE} device usb:1-1 product:fake model:Pixel_8\n");
                }
                lines
            }
            ["-s", serial, "install", "-r", path] => {
                self.note(serial, &format!("install {path}"));
                "Success\n".to_owned()
            }
            ["-s", _, "emu", "avd", "name"] => format!("{AVD}\nOK\n"),
            ["-s", serial, "emu", "kill"] => {
                self.turn(serial, false);
                String::new()
            }
            ["-s", serial, "emu", change @ ("fold" | "unfold")] => {
                self.note(serial, change);
                "OK\n".to_owned()
            }
            ["-s", serial, "emu", "geo", rest @ ..] => {
                self.note(serial, &format!("geo {}", rest.join(" ")));
                "OK\n".to_owned()
            }
            ["-s", _, "shell", script] if script.starts_with("getprop") => {
                "16\n1\nfalse\n".to_owned()
            }
            ["-s", _, "shell", script] if script.starts_with("screencap") => {
                BASE64.encode(SCREENSHOT)
            }
            ["-s", serial, "shell", script] => self.shell(serial, script),
            _ => String::new(),
        })
    }
}

struct FakeRunner(Arc<Fake>);

impl Runner for FakeRunner {
    fn run<'a>(
        &'a self,
        invocation: &'a Invocation,
        _limit: Duration,
    ) -> BoxFuture<'a, std::io::Result<Output>> {
        let args: Vec<&str> = invocation.args.iter().map(String::as_str).collect();
        let answer = self.0.answer(&args).map(|stdout| Output {
            success: true,
            code: Some(0),
            stdout,
            stderr: String::new(),
        });
        Box::pin(async move { answer })
    }

    /// Only an emulator is started.
    fn start(&self, _: &Invocation) -> std::io::Result<Box<dyn Started>> {
        self.0.turn(AVD_SERIAL, true);
        Ok(Box::new(FakeProcess(
            Arc::clone(&self.0),
            AVD_SERIAL.to_owned(),
        )))
    }

    /// Only a helper is connected to: `otd --simulator-helper <udid>` or `adb -s <serial> …`.
    fn connect(&self, invocation: &Invocation) -> std::io::Result<Connection> {
        let id = invocation.args.get(1).cloned().unwrap_or_default();
        let (input, commands) = tokio::io::duplex(64 * 1024);
        let (output, messages) = tokio::io::duplex(1024 * 1024);
        let fake = Arc::clone(&self.0);
        tokio::spawn({
            let id = id.clone();
            async move {
                // An error is the other end hanging up.
                let _ = help(&fake, &id, commands, messages).await;
                fake.note(&id, "disconnected");
            }
        });
        Ok(Connection {
            input: Box::new(input),
            output: Box::new(output),
            process: Box::new(FakeProcess(Arc::clone(&self.0), id)),
        })
    }
}

/// Runs while its device does.
struct FakeProcess(Arc<Fake>, String);

impl Started for FakeProcess {
    fn exited(&mut self) -> Option<String> {
        (!self.0.is_on(&self.1)).then(String::new)
    }

    fn stop(&mut self) {
        self.0.turn(&self.1, false);
    }
}

/// What a simulator's helper answers when it is asked something.
fn told(command: &str) -> Option<String> {
    match command {
        "app" => Some(APP_PID.to_string()),
        "tree" => {
            let nodes = ELEMENTS.iter().enumerate();
            let tree = ios::Tree {
                pid: APP_PID,
                width: SCREEN_SIZE.0.into(),
                height: SCREEN_SIZE.1.into(),
                elements: nodes
                    .map(|(index, (role, _, label, frame))| ios::Node {
                        depth: usize::from(index > 0),
                        role: (*role).to_owned(),
                        label: (*label).to_owned(),
                        frame: frame.map(f64::from),
                    })
                    .collect(),
            };
            serde_json::to_string(&tree).ok()
        }
        _ => None,
    }
}

/// Be a device's helper (see [`wire`]): take every command, and send the picture again and again while
/// it is shown.
async fn help(
    fake: &Fake,
    id: &str,
    commands: DuplexStream,
    mut messages: DuplexStream,
) -> std::io::Result<()> {
    let ready = wire::message(wire::READY, &[wire::VERSION.as_bytes()]);
    messages.write_all(&ready).await?;
    let mut lines = BufReader::new(commands).lines();
    let mut ticks = tokio::time::interval(FRAME_EVERY);
    let mut shown = false;
    let mut turned = false;
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                let (number, command) = line.split_once(' ').unwrap_or((&line, ""));
                if let Some(said) = told(command) {
                    let answer = wire::message(wire::DATA, &[number.as_bytes(), b" ", said.as_bytes()]);
                    messages.write_all(&answer).await?;
                    continue;
                }
                fake.note(id, command);
                match command.split(' ').next() {
                    Some("show") => shown = true,
                    Some("hide") => shown = false,
                    Some("turn") => turned = !turned,
                    _ => {}
                }
                let answer = wire::message(wire::ANSWER, &[number.as_bytes()]);
                messages.write_all(&answer).await?;
            }
            _ = ticks.tick() => {
                if !fake.is_on(id) {
                    let gone = wire::message(wire::FATAL, &[b"it was shut down"]);
                    return messages.write_all(&gone).await;
                }
                if shown {
                    fake.note(id, "frame");
                    let (mut width, mut height) = SCREEN_SIZE;
                    let mut screen = SCREEN;
                    if turned {
                        (width, height, screen) = (height, width, TURNED_SCREEN);
                    }
                    let frame = wire::message(
                        wire::FRAME,
                        &[&width.to_be_bytes(), &height.to_be_bytes(), screen],
                    );
                    messages.write_all(&frame).await?;
                }
            }
        }
    }
}

/// Never answers.
const NOWHERE: &str = "nowhere";
/// Accepts no key.
const LOCKED: &str = "locked";
/// Is switched off once its devices were listed and it got its first helper.
const ATTIC: &str = "attic";
/// Has no Xcode, as it runs Linux.
const LINUX: &str = "linux-box";

/// Made-up machines over SSH. Any name is a Mac with the devices of [`DeviceHost::fake`], without the
/// phone; `nowhere`, `locked`, `attic` and `linux-box` are what their constants say. Only `ssh` is fake: the
/// tools' commands are answered as on this machine, and every other script runs in a real shell here,
/// with a folder of its own as the home folder.
pub(crate) fn link(log: Option<PathBuf>) -> Link {
    let homes = tempfile::tempdir().ok().map(Arc::new);
    let program = homes.as_ref().map_or_else(PathBuf::new, |homes| {
        let program = homes.path().join("otd");
        // The helper is only copied, never run.
        let _ = std::fs::write(&program, "made up");
        program
    });
    let pools = {
        let log = log.clone();
        let gateways = crate::simlock::fake::Gateways::default();
        Arc::new(move |address: &PoolAddress, token: &PoolToken| {
            let fake = || Fake::of(address.name(), log.clone());
            gateways.connect(address, token, fake)
        })
    };
    let runner = FakeSsh {
        log,
        homes,
        machines: Mutex::default(),
    };
    Link {
        runner: Arc::new(runner),
        ssh: Arc::new(|| Ok(ot_ssh::Ssh::new("/fake").with_bin("ssh"))),
        source: HelperSource::made_up(program),
        pools,
    }
}

struct FakeSsh {
    log: Option<PathBuf>,
    homes: Option<Arc<tempfile::TempDir>>,
    machines: Mutex<BTreeMap<String, Arc<Fake>>>,
}

/// The words of a shell command that [`ot_ssh::shell_quote`] wrote.
fn words(command: &str) -> Vec<String> {
    let (mut words, mut word) = (Vec::new(), None::<String>);
    let (mut quoted, mut letters) = (false, command.chars());
    while let Some(letter) = letters.next() {
        match letter {
            '\'' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if !quoted => word.get_or_insert_default().extend(letters.next()),
            ' ' if !quoted => words.extend(word.take()),
            letter => word.get_or_insert_default().push(letter),
        }
    }
    words.extend(word);
    words
}

/// The tool a script runs, if that is all it does.
fn tool(script: &str) -> Option<Invocation> {
    let rest = words(script.strip_prefix("exec env ")?);
    let mut rest = rest.into_iter().skip_while(|word| {
        let name = word.split_once('=').map(|(name, _)| name);
        name.is_some_and(|name| name.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
    });
    Some(Invocation {
        program: PathBuf::from(rest.next()?),
        args: rest.collect(),
        env: Vec::new(),
        stdin: None,
    })
}

impl FakeSsh {
    /// The machine an `ssh` command is for, and the script it runs there.
    fn read(&self, invocation: &Invocation) -> (String, String) {
        let mut args = invocation.args.iter().rev();
        let script = args.next().map(|command| words(command));
        let machine = args.next().cloned().unwrap_or_default();
        let script = script.and_then(|words| words.into_iter().nth(2));
        (machine, script.unwrap_or_default())
    }

    fn machine(&self, name: &str) -> FakeRunner {
        let mut machines = self.machines.lock().unwrap_or_else(PoisonError::into_inner);
        let fake = machines.entry(name.to_owned()).or_insert_with(|| {
            let fake = Fake::of(name, self.log.clone());
            fake.turn_quietly(IPHONE);
            Arc::new(fake)
        });
        FakeRunner(Arc::clone(fake))
    }

    fn home(&self, name: &str) -> std::io::Result<PathBuf> {
        let homes = self.homes.as_ref();
        let homes = homes.ok_or_else(|| std::io::Error::other("no temporary folder"))?;
        let home = homes.path().join(name);
        std::fs::create_dir_all(&home)?;
        Ok(home)
    }

    /// The files put into the folders of otd's helpers, each as `<folder>/<file>`.
    fn helpers(home: &std::path::Path) -> Vec<String> {
        let names = |folder: PathBuf| {
            let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
            let names = entries.map(|entry| entry.file_name().to_string_lossy().into_owned());
            // Neither a file that is still being copied nor the mark of an otd.
            names
                .filter(|name| !name.starts_with('.'))
                .collect::<Vec<_>>()
        };
        let root = home.join(FOLDER);
        let folders = names(root.clone()).into_iter();
        let files = folders.flat_map(|folder| {
            let files = names(root.join(&folder)).into_iter();
            files.map(move |file| format!("{folder}/{file}"))
        });
        files.collect()
    }

    /// Why `ssh` cannot connect.
    fn refusal(&self, name: &str) -> std::io::Result<Option<String>> {
        let refused = format!("ssh: connect to host {name} port 22: Connection refused");
        Ok(match name {
            NOWHERE => Some(refused),
            LOCKED => Some(format!("{name}: Permission denied (publickey,password).")),
            ATTIC if !Self::helpers(&self.home(name)?).is_empty() => Some(refused),
            _ => None,
        })
    }

    fn probe(name: &str, helpers: &[String]) -> String {
        let system = if name == LINUX {
            "os=Linux\narch=x86_64\nhome=/home/me\nversion=Ubuntu 26.04 LTS\n"
        } else {
            "os=Darwin\narch=arm64\nhome=/Users/me\nversion=macOS 27.2\n\
             xcode=/Applications/Xcode.app/Contents/Developer\n"
        };
        let mut text = format!(
            "{system}adb=/fake/sdk/platform-tools/adb\nemulator=/fake/sdk/emulator/emulator\n\
             gpu=yes\navd={AVD}\n"
        );
        for line in AVD_CONFIG.lines() {
            text += &format!(" {line}\n");
        }
        for file in helpers {
            text += &format!("helper={file}\nmarked=yes\n");
        }
        text
    }
}

impl Runner for FakeSsh {
    fn run<'a>(
        &'a self,
        invocation: &'a Invocation,
        limit: Duration,
    ) -> BoxFuture<'a, std::io::Result<Output>> {
        Box::pin(async move {
            let (name, script) = self.read(invocation);
            if let Some(stderr) = self.refusal(&name)? {
                return Ok(Output {
                    success: false,
                    code: Some(255),
                    stdout: String::new(),
                    stderr,
                });
            }
            let home = self.home(&name)?;
            if script.starts_with(PROBE_MARK) {
                return Ok(Output {
                    success: true,
                    code: Some(0),
                    stdout: Self::probe(&name, &Self::helpers(&home)),
                    stderr: String::new(),
                });
            }
            if let Some(tool) = tool(&script) {
                return self.machine(&name).run(&tool, limit).await;
            }
            let home = home.display().to_string();
            let shell = Invocation {
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".to_owned(), script],
                env: vec![
                    ("HOME".to_owned(), home.clone()),
                    ("TMPDIR".to_owned(), home),
                ],
                stdin: invocation.stdin.clone(),
            };
            SystemRunner.run(&shell, limit).await
        })
    }

    /// Only an emulator is started.
    fn start(&self, invocation: &Invocation) -> std::io::Result<Box<dyn Started>> {
        let (name, _) = self.read(invocation);
        self.machine(&name).start(invocation)
    }

    fn connect(&self, invocation: &Invocation) -> std::io::Result<Connection> {
        let (name, script) = self.read(invocation);
        let helper = tool(&script).ok_or_else(|| std::io::Error::other("no helper to run"))?;
        self.machine(&name).connect(&helper)
    }
}
