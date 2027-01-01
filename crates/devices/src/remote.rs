//! One machine reached over SSH: finding its tools, putting otd's own helpers on it, and its
//! [`DeviceHost`], which is the one this machine has with other tools under it.
//!
//! One script, the probe, looks for everything at once ([`Finder`]'s work on this machine), since each
//! command costs a round trip. Its answer is kept for [`PROBE_AGE`].
//!
//! **Helpers.** What a device's screen needs besides the platform's tools is put on the machine when its
//! devices are listed first: the simulator helper, which is otd's own program ([`HelperSource`]), and the
//! file for Android devices. They go into `~/.openthrottle/devices/<version>`, the version being their pin
//! ([`crate::helpers`]). Once a new one is there, the same file is removed from the folders of other
//! versions, unless another otd says that it uses that folder: each leaves a mark ([`MARK`]) in its own.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ot_ssh::{Platform, ReleaseSource, SshError, Target, shell_quote};
use sha2::{Digest as _, Sha256};
use tokio::time::Instant;

use crate::device::{DeviceState, HostDevice};
use crate::discover::{Finder, Helpers, Os, Tools};
use crate::helpers::{Helper, HelperStatus, MachineVersions, Place, Progress, Work, standing};
use crate::host::{DeviceHost, Error};
use crate::server;
use crate::ssh::{FOLDER, LARGE_FILE, SshRunner, ssh_error};

/// How long what the probe found is used before it looks again.
const PROBE_AGE: Duration = Duration::from_secs(30);
/// How soon a list looks again, and how soon a machine that did not answer is tried again.
const LIST_AGE: Duration = Duration::from_secs(3);
/// `ssh` gives up on a connection after 15 s; a login shell may be slow to start.
const PROBE_LIMIT: Duration = Duration::from_secs(40);
/// How long a list waits for a machine. After that it has what is known, and the next list has the rest.
const LIST_WAIT: Duration = Duration::from_secs(4);
/// What the name of an otd's mark in a folder starts with; that otd's own name follows.
const MARK: &str = ".used-by-";
/// The first line of the probe, by which the made-up machines know it.
pub(crate) const PROBE_MARK: &str = "# otd looks for device tools";

/// Prints `key=value` lines. An AVD's `config.ini` follows its `avd=` line, each line after a space.
/// `ANDROID_HOME` is often set only for login shells, so one is asked when no SDK is where it usually is.
const PROBE: &str = r#"
echo "os=$(uname -s)"; echo "arch=$(uname -m)"; echo "home=$HOME"
if [ "$(uname -s)" = Darwin ]; then
  echo "version=macOS $(sw_vers -productVersion)"
  for d in "$DEVELOPER_DIR" "$(readlink /var/db/xcode_select_link)" /Applications/Xcode.app/Contents/Developer; do
    if [ -n "$d" ] && [ -f "$d/usr/bin/simctl" ]; then echo "xcode=$d"; break; fi
  done
elif [ -r /etc/os-release ]; then
  echo "version=$(. /etc/os-release; echo "$PRETTY_NAME")"
fi
look() {
  for s in "$@"; do
    [ -n "$s" ] || continue
    [ -n "$adb" ] || { [ -f "$s/platform-tools/adb" ] && adb="$s/platform-tools/adb"; }
    [ -n "$emulator" ] || { [ -f "$s/emulator/emulator" ] && emulator="$s/emulator/emulator"; }
  done
}
adb=; emulator=
look "$ANDROID_HOME" "$ANDROID_SDK_ROOT" "$HOME/Library/Android/sdk" "$HOME/Android/Sdk"
if [ -z "$adb" ] && [ -z "$emulator" ] && [ -n "$SHELL" ]; then
  said=$("$SHELL" -lc 'echo "otd:$ANDROID_HOME"; echo "otd:$ANDROID_SDK_ROOT"' </dev/null 2>/dev/null | sed -n 's/^otd://p')
  look "$(echo "$said" | sed -n 1p)" "$(echo "$said" | sed -n 2p)"
fi
[ -n "$adb" ] || adb=$(command -v adb)
[ -n "$emulator" ] || emulator=$(command -v emulator)
echo "adb=$adb"; echo "emulator=$emulator"
if [ "$(uname -s)" = Darwin ] || ls /dev/dri/renderD* >/dev/null 2>&1; then echo "gpu=yes"; fi
for i in "${ANDROID_AVD_HOME:-$HOME/.android/avd}"/*.ini; do
  [ -f "$i" ] || continue
  n=$(basename "$i" .ini); p=$(sed -n 's/^path *= *//p' "$i"); [ -n "$p" ] || p="${i%.ini}.avd"
  if [ -f "$p/config.ini" ]; then echo "avd=$n"; sed 's/^/ /' "$p/config.ini"; echo; fi
done
"#;

/// What the probe found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Probe {
    os: String,
    arch: String,
    home: String,
    /// "macOS 27.2".
    version: String,
    xcode: Option<PathBuf>,
    adb: Option<PathBuf>,
    emulator: Option<PathBuf>,
    gpu: bool,
    /// The helpers that are there, each by its version's folder. The newest come first.
    helpers: Vec<(Helper, String)>,
    /// This otd's folder has its mark.
    marked: bool,
    /// The name and settings of each AVD.
    avds: Vec<(String, String)>,
}

impl Probe {
    fn parse(text: &str) -> Self {
        let mut found = Self::default();
        for line in text.lines() {
            if let Some(setting) = line.strip_prefix(' ') {
                if let Some((_, config)) = found.avds.last_mut() {
                    config.push_str(setting);
                    config.push('\n');
                }
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            // `command -v` names an alias or a function too.
            let path = || value.starts_with('/').then(|| PathBuf::from(value));
            match key {
                "os" => value.clone_into(&mut found.os),
                "arch" => value.clone_into(&mut found.arch),
                "home" => value.clone_into(&mut found.home),
                "version" => value.clone_into(&mut found.version),
                "xcode" => found.xcode = path(),
                "adb" => found.adb = path(),
                "emulator" => found.emulator = path(),
                "gpu" => found.gpu = true,
                "helper" => {
                    if let Some((folder, file)) = value.split_once('/') {
                        found.helpers.push((helper_in(file), folder.to_owned()));
                    }
                }
                "marked" => found.marked = true,
                "avd" => found.avds.push((value.to_owned(), String::new())),
                _ => {}
            }
        }
        found
    }

    /// The versions of `helper` that are there.
    fn versions(&self, helper: Helper) -> Vec<String> {
        let of = self.helpers.iter().filter(|(kind, _)| *kind == helper);
        of.map(|(_, folder)| folder.clone()).collect()
    }

    fn has(&self, helper: Helper, version: &str) -> bool {
        self.helpers.contains(&(helper, version.to_owned()))
    }

    /// The helpers its devices need.
    fn needs(&self) -> Vec<Helper> {
        let simulator = self.xcode.as_ref().map(|_| Helper::Simulator);
        let server = self.adb.as_ref().map(|_| Helper::AndroidServer);
        server.into_iter().chain(simulator).collect()
    }

    fn system(&self) -> Option<Os> {
        match self.os.as_str() {
            "Darwin" => Some(Os::MacOs),
            "Linux" => Some(Os::Linux),
            _ => None,
        }
    }
}

/// The helper a file in a version's folder is.
fn helper_in(file: &str) -> Helper {
    if file == file_of(Helper::Simulator) {
        Helper::Simulator
    } else {
        Helper::AndroidServer
    }
}

/// A helper's file in its version's folder.
fn file_of(helper: Helper) -> &'static str {
    match helper {
        Helper::Simulator => "otd",
        Helper::AndroidServer => server::file_name(),
    }
}

/// The same of any version, for a shell to match.
const fn files_of(helper: Helper) -> &'static str {
    match helper {
        Helper::Simulator => "otd",
        Helper::AndroidServer => "ot-device-server-*.dex",
    }
}

/// Where the program with the simulator helper in it comes from.
#[derive(Clone, Debug)]
pub(crate) struct HelperSource {
    /// otd's version, which names the folder on the other machine.
    version: String,
    /// The running program; it fits a machine of the same system and processor.
    program: Option<PathBuf>,
    /// It is made up, and fits every machine.
    made_up: bool,
    /// Tells this otd from others that use the same machine.
    owner: String,
    /// Where a program for another system comes from, when not from this version's release.
    release: Option<ReleaseSource>,
}

impl HelperSource {
    /// `owner` is made of letters and digits.
    pub(crate) fn new(version: &str, program: Option<PathBuf>, owner: String) -> Self {
        Self {
            version: version.to_owned(),
            program,
            made_up: false,
            owner,
            release: None,
        }
    }

    /// otd's version.
    pub(crate) fn version(&self) -> &str {
        &self.version
    }

    /// `program` stands in for the helper on every machine.
    pub(crate) fn made_up(program: PathBuf) -> Self {
        Self {
            made_up: true,
            ..Self::new("1.0.0", Some(program), "fake".to_owned())
        }
    }

    /// The name of this version's folder. A build that is not a release has its contents in it, as its
    /// version stays the same from one build to the next.
    async fn folder(&self) -> String {
        let program = self.program.clone();
        let hash = tokio::task::spawn_blocking(move || {
            let mut hasher = Sha256::new();
            let mut file = std::fs::File::open(program?).ok()?;
            std::io::copy(&mut file, &mut hasher).ok()?;
            Some(hex(&hasher.finalize()))
        });
        let hash = hash.await.ok().flatten().unwrap_or_default();
        let version: String = self
            .version
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let short = &hash[..hash.len().min(12)];
        format!("{version}-{short}").trim_matches('-').to_owned()
    }

    /// Whether the running program runs there too.
    fn fits(&self, there: &Probe) -> bool {
        let here = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            other => other,
        };
        self.made_up || (cfg!(target_os = "macos") && there.os == "Darwin" && there.arch == here)
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Hands out what the probe found.
#[derive(Default)]
struct RemoteFinder {
    probe: Mutex<Option<Probe>>,
    /// This version's folder there, once its name is known.
    folder: Mutex<String>,
    /// What is done about the helpers there.
    progress: Progress<Helper>,
}

impl Finder for RemoteFinder {
    fn tools(&self) -> Tools {
        let probe = lock(&self.probe).clone().unwrap_or_default();
        let version = lock(&self.folder).clone();
        let folder = format!("{}/{FOLDER}/{version}", probe.home);
        let simulator = if probe.has(Helper::Simulator, &version) {
            Ok(PathBuf::from(format!("{folder}/otd")))
        } else {
            Err(match self.progress.of(&Helper::Simulator) {
                Some(Work::Failed(why)) => why,
                _ => "otd's helper is not on that machine yet".to_owned(),
            })
        };
        Tools {
            os: probe.system().unwrap_or(Os::Linux),
            xcode: probe.xcode,
            adb: probe.adb,
            emulator: probe.emulator,
            gpu: probe.gpu,
            helpers: Some(Helpers {
                simulator,
                server: PathBuf::from(format!("{folder}/{}", server::file_name())),
            }),
        }
    }

    fn avd_config(&self, name: &str) -> Option<String> {
        let probe = lock(&self.probe);
        let avds = &probe.as_ref()?.avds;
        let (_, config) = avds.iter().find(|(avd, _)| avd == name)?;
        Some(config.clone())
    }
}

/// How the connection to a machine stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reached {
    /// It was not tried yet.
    Unknown,
    Yes,
    /// Why not.
    No(String),
}

/// One line of a connection test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// "SSH", "adb".
    pub label: &'static str,
    pub ok: bool,
    /// What was found, or what is wrong.
    pub detail: String,
    /// What to do about it.
    pub fix: Option<String>,
}

struct Standing {
    /// When the machine was probed last, whether it answered or not.
    probed: Option<Instant>,
    reached: Reached,
    /// Its devices as they were listed last.
    seen: Vec<HostDevice>,
}

pub(crate) struct RemoteHost {
    name: String,
    runner: SshRunner,
    finder: Arc<RemoteFinder>,
    host: DeviceHost,
    source: HelperSource,
    standing: Mutex<Standing>,
    /// Held while it is probed, listed or given the helpers, so each happens once at a time.
    probing: tokio::sync::Mutex<()>,
    listing: tokio::sync::Mutex<()>,
    installing: tokio::sync::Mutex<()>,
}

impl RemoteHost {
    /// `seen` is what [`Self::seen`] gave before otd was restarted.
    pub(crate) fn new(runner: SshRunner, source: HelperSource, seen: Vec<HostDevice>) -> Self {
        let finder = Arc::new(RemoteFinder::default());
        Self {
            name: runner.target().display(),
            host: DeviceHost::new(
                Arc::clone(&finder) as Arc<dyn Finder>,
                Arc::new(runner.clone()),
            ),
            runner,
            finder,
            source,
            standing: Mutex::new(Standing {
                probed: None,
                reached: Reached::Unknown,
                seen,
            }),
            probing: tokio::sync::Mutex::default(),
            listing: tokio::sync::Mutex::default(),
            installing: tokio::sync::Mutex::default(),
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn reached(&self) -> Reached {
        lock(&self.standing).reached.clone()
    }

    /// Its devices as they were listed last.
    pub(crate) fn seen(&self) -> Vec<HostDevice> {
        lock(&self.standing).seen.clone()
    }

    /// Its devices for the user: while it cannot be reached, those it had, with the reason.
    pub(crate) fn devices(&self) -> Vec<HostDevice> {
        let standing = lock(&self.standing);
        let away = match &standing.reached {
            Reached::Yes => None,
            Reached::Unknown => Some(format!("Still connecting to {}", self.name)),
            Reached::No(why) => Some(why.clone()),
        };
        let mut devices = standing.seen.clone();
        for device in &mut devices {
            device.machine = Some(self.name.clone());
            if let Some(why) = &away {
                device.offline = true;
                device.state = DeviceState::Shutdown;
                device.serial = None;
                device.problem = Some(why.clone());
            }
        }
        devices
    }

    async fn probe(&self) -> std::io::Result<Probe> {
        if lock(&self.finder.folder).is_empty() {
            let folder = self.source.folder().await;
            *lock(&self.finder.folder) = folder;
        }
        let folder = lock(&self.finder.folder).clone();
        let script = format!(
            "{PROBE_MARK}{PROBE}cd \"$HOME/{FOLDER}\" 2>/dev/null || exit 0\n\
             ls -t */{} */{} 2>/dev/null | sed 's/^/helper=/'\n\
             if [ -e {folder}/{MARK}{} ]; then echo marked=yes; fi\n",
            files_of(Helper::Simulator),
            files_of(Helper::AndroidServer),
            self.source.owner
        );
        let text = self.runner.checked(&script, None, PROBE_LIMIT).await?;
        Ok(Probe::parse(&text))
    }

    /// Look at the machine unless that was done at most `age` ago.
    async fn look(&self, age: Duration) -> Result<(), Error> {
        let _one = self.probing.lock().await;
        // A command that could not reach it says more than a probe from before.
        let lost = self.runner.take_failure().is_some();
        let known = {
            let standing = lock(&self.standing);
            let fresh = |age| standing.probed.is_some_and(|at| at.elapsed() < age);
            match &standing.reached {
                Reached::Yes if fresh(age) && !lost => Some(Ok(())),
                Reached::No(why) if fresh(LIST_AGE) => {
                    Some(Err(Error::Offline(self.name.clone(), why.clone())))
                }
                _ => None,
            }
        };
        if let Some(known) = known {
            return known;
        }
        let looked = match self.probe().await {
            Ok(probe) if probe.system().is_some() => {
                *lock(&self.finder.probe) = Some(probe);
                Ok(())
            }
            Ok(_) => Err("it is neither a Mac nor a Linux machine".to_owned()),
            Err(err) => Err(trouble(&self.name, &err).0),
        };
        let mut standing = lock(&self.standing);
        standing.probed = Some(Instant::now());
        standing.reached = match &looked {
            Ok(()) => Reached::Yes,
            Err(why) => Reached::No(why.clone()),
        };
        looked.map_err(|why| Error::Offline(self.name.clone(), why))
    }

    /// Its [`DeviceHost`], once the machine answers.
    pub(crate) async fn host(&self) -> Result<&DeviceHost, Error> {
        self.look(PROBE_AGE).await?;
        Ok(&self.host)
    }

    /// The same, with otd's helpers on the machine: a screen needs them. Without the simulator helper
    /// Android devices still work, and a simulator's screen says why it does not.
    pub(crate) async fn host_with_helpers(&self) -> Result<&DeviceHost, Error> {
        self.host().await?;
        self.install().await;
        Ok(&self.host)
    }

    /// The same without waiting, to ask for what is open already.
    pub(crate) const fn host_now(&self) -> &DeviceHost {
        &self.host
    }

    /// List its devices again, and wait for that a moment. The first list also begins to put the
    /// helpers there.
    pub(crate) async fn refresh(self: &Arc<Self>) {
        let this = Arc::clone(self);
        // Goes on when nobody waits any more: the next list has what it found.
        let listing = tokio::spawn(async move {
            let Ok(_one) = this.listing.try_lock() else {
                // Another list is under way.
                drop(this.listing.lock().await);
                return;
            };
            if this.look(LIST_AGE).await.is_err() {
                return;
            }
            this.runner.take_failure();
            let listing = this.host.list().await;
            let lost = this.runner.take_failure();
            {
                let mut standing = lock(&this.standing);
                match lost {
                    // What it listed is what it could not ask.
                    Some(why) => standing.reached = Reached::No(why),
                    None => standing.seen = listing.devices,
                }
            }
            let install = Arc::clone(&this);
            tokio::spawn(async move { install.install().await });
        });
        let _ = tokio::time::timeout(LIST_WAIT, listing).await;
    }

    /// Have this version of the helpers this machine's devices need, see [`crate::helpers`]. Why one
    /// could not be put there is in the finder's progress.
    async fn install(&self) {
        let _one = self.installing.lock().await;
        let Some(probe) = lock(&self.finder.probe).clone() else {
            return;
        };
        let pin = lock(&self.finder.folder).clone();
        let needs = probe.needs();
        for helper in &needs {
            if probe.has(*helper, &pin) {
                continue;
            }
            let place = Folder {
                host: self,
                probe: &probe,
                helper: *helper,
            };
            let name = format!("{} on {}", called(*helper), self.name);
            let progress = &self.finder.progress;
            let kept = progress.keep_current(*helper, &name, &place, &pin);
            if kept.await.is_ok()
                && let Some(probe) = &mut *lock(&self.finder.probe)
            {
                probe.helpers.retain(|(kind, _)| kind != helper);
                probe.helpers.push((*helper, pin.clone()));
                probe.marked = true;
            }
        }
        // Another otd of this version put them there: say that this one uses them too.
        if !probe.marked && needs.iter().any(|helper| probe.has(*helper, &pin)) {
            let mark = format!(": >\"$HOME/{FOLDER}/{pin}/{MARK}{}\"", self.source.owner);
            let _ = self.runner.checked(&mark, None, PROBE_LIMIT).await;
        }
    }

    /// Look again and install what is missing or stale.
    pub(crate) async fn update_helpers(&self, helper: Helper) -> Result<(), Error> {
        self.look(Duration::ZERO).await?;
        self.install().await;
        match self.finder.progress.of(&helper) {
            Some(Work::Failed(why)) => Err(Error::Helper(self.name.clone(), why)),
            _ => Ok(()),
        }
    }

    /// What is being put there now, or on a device there.
    pub(crate) fn preparing(&self) -> Option<String> {
        let progress = &self.finder.progress;
        progress.running().or_else(|| self.host.preparing())
    }

    /// The versions of its tools and helpers.
    pub(crate) async fn versions(&self) -> MachineVersions {
        let mut versions = MachineVersions {
            machine: Some(self.name.clone()),
            tools: Vec::new(),
            helpers: Vec::new(),
            problem: None,
        };
        if let Err(err) = self.look(LIST_AGE).await {
            versions.problem = Some(match err {
                Error::Offline(_, why) => why,
                err => err.to_string(),
            });
            return versions;
        }
        let (tools, devices) = tokio::join!(self.host.tool_versions(), self.host.device_helpers());
        let probe = lock(&self.finder.probe).clone().unwrap_or_default();
        let pin = lock(&self.finder.folder).clone();
        let own = |helper| {
            let work = self.finder.progress.of(&helper);
            let (installed, state) = standing(&probe.versions(helper), &pin, work);
            HelperStatus {
                helper,
                device: None,
                installed,
                wanted: pin.clone(),
                state,
            }
        };
        versions.tools = tools;
        versions.helpers = probe.needs().into_iter().map(own).collect();
        versions.helpers.extend(devices);
        versions
    }

    /// Copy `file` into this version's folder as `name`. It gets that name only once it arrived whole.
    async fn put(&self, file: &Path, name: &str) -> Result<(), String> {
        let from = file.to_owned();
        let hash = tokio::task::spawn_blocking(move || {
            std::fs::read(from).map(|bytes| hex(&Sha256::digest(bytes)))
        });
        let hash = hash
            .await
            .map_err(|err| err.to_string())?
            .map_err(|err| err.to_string())?;
        let put = format!(
            "cat >\"$t\"; s=$( (shasum -a 256 \"$t\" 2>/dev/null || sha256sum \"$t\") | cut -d' ' -f1); \
             [ \"$s\" = {hash} ] || {{ echo 'the copy did not arrive whole' >&2; exit 1; }}"
        );
        self.place(&put, name, Some(file.to_owned())).await
    }

    /// Run `put`, which fills the file `$t`, and give that its `name`.
    async fn place(&self, put: &str, name: &str, stdin: Option<PathBuf>) -> Result<(), String> {
        let folder = lock(&self.finder.folder).clone();
        let owner = &self.source.owner;
        let script = format!(
            "set -e; umask 077; d=\"$HOME/{FOLDER}/{folder}\"; mkdir -p \"$d\"; : >\"$d/{MARK}{owner}\"; t=\"$d/.new.$$\"; \
             trap 'rm -f \"$t\"' EXIT; {put}; chmod 700 \"$t\"; mv -f \"$t\" \"$d\"/{}",
            shell_quote(name)
        );
        let done = self.runner.checked(&script, stdin, LARGE_FILE).await;
        done.map(|_| ()).map_err(|err| err.to_string())
    }

    async fn put_simulator_helper(&self, probe: &Probe) -> Result<(), String> {
        let failed = |why: String| format!("otd's helper could not be put on {}: {why}", self.name);
        if let Some(program) = &self.source.program
            && self.source.fits(probe)
        {
            return self.put(program, "otd").await.map_err(failed);
        }
        // Another system or processor: the program this version's release has for it, checked here
        // before any of it is sent.
        let release = async {
            let platform = Platform::parse_uname(&format!("{} {}", probe.os, probe.arch))?;
            let source = match &self.source.release {
                Some(source) => source.clone(),
                None => ReleaseSource::for_version(&self.source.version)?,
            };
            source.download(platform, &self.source.version).await
        };
        let archive = release.await.map_err(|err| failed(err.to_string()))?;
        let file = tempfile::NamedTempFile::new().and_then(|file| {
            std::fs::write(file.path(), &archive.bytes)?;
            Ok(file)
        });
        let file = file.map_err(|err| failed(err.to_string()))?;
        let put = self.place(
            "tar xzOf - otd >\"$t\"; test -s \"$t\"",
            "otd",
            Some(file.path().to_owned()),
        );
        put.await.map_err(failed)
    }

    /// Look at the machine now and say, a line each, what is there and what to do about the rest.
    pub(crate) async fn check(&self) -> Vec<Check> {
        let probe = match self.probe().await {
            Ok(probe) => probe,
            Err(err) => {
                let (detail, fix) = trouble(&self.name, &err);
                return vec![Check {
                    label: "SSH",
                    ok: false,
                    detail,
                    fix: Some(fix),
                }];
            }
        };
        let system = probe.system();
        let mut checks = vec![
            Check {
                label: "SSH",
                ok: true,
                detail: "Connected without a password".to_owned(),
                fix: None,
            },
            Check {
                label: "Operating system",
                ok: system.is_some(),
                detail: match probe.version.as_str() {
                    "" => format!("{} ({})", probe.os, probe.arch),
                    version => format!("{version} ({})", probe.arch),
                },
                fix: system
                    .is_none()
                    .then(|| "Devices need a Mac or a Linux machine".to_owned()),
            },
        ];
        if system.is_none() {
            return checks;
        }
        *lock(&self.finder.probe) = Some(probe.clone());
        let listing = self.host.list().await;
        checks.extend(checks::of_tools(&listing, &probe));
        checks
    }
}

/// What a step calls a helper.
const fn called(helper: Helper) -> &'static str {
    match helper {
        Helper::Simulator => "the simulator helper",
        Helper::AndroidServer => "the Android helper",
    }
}

/// The folders of the versions on another machine, for one helper.
struct Folder<'a> {
    host: &'a RemoteHost,
    probe: &'a Probe,
    helper: Helper,
}

impl Place for Folder<'_> {
    async fn installed(&self) -> Result<Vec<String>, String> {
        let list = format!(
            "cd \"$HOME/{FOLDER}\" 2>/dev/null || exit 0; ls -t */{} 2>/dev/null; true",
            files_of(self.helper)
        );
        let listed = self.host.runner.checked(&list, None, PROBE_LIMIT).await;
        let listed = listed.map_err(|err| err.to_string())?;
        let folder = |line: &str| Some(line.split_once('/')?.0.to_owned());
        Ok(listed.lines().filter_map(folder).collect())
    }

    async fn install(&self) -> Result<(), String> {
        match self.helper {
            Helper::Simulator => self.host.put_simulator_helper(self.probe).await,
            Helper::AndroidServer => {
                let file = tempfile::NamedTempFile::new().and_then(|file| {
                    std::fs::write(file.path(), server::SERVER)?;
                    Ok(file)
                });
                let file = file.map_err(|err| err.to_string())?;
                let name = file_of(self.helper);
                self.host.put(file.path(), name).await
            }
        }
    }

    /// A folder that another otd marked is left alone. One with nothing but marks left goes too.
    async fn remove_others(&self) -> Result<(), String> {
        let pin = lock(&self.host.finder.folder).clone();
        let files = files_of(self.helper);
        let mark = format!("{MARK}{}", self.host.source.owner);
        let script = format!(
            "cd \"$HOME/{FOLDER}\" || exit 0\n\
             for f in */{files}; do\n\
             [ -f \"$f\" ] || continue; o=${{f%/*}}; [ \"$o\" != {pin} ] || continue\n\
             rm -f \"$o/{mark}\"\n\
             for u in \"$o\"/{MARK}*; do if [ -e \"$u\" ]; then continue 2; fi; done\n\
             rm -f \"$f\"; if [ -z \"$(ls \"$o\")\" ]; then rm -rf \"$o\"; fi\n\
             done"
        );
        let removed = self.host.runner.checked(&script, None, PROBE_LIMIT).await;
        removed.map(|_| ()).map_err(|err| err.to_string())
    }
}

mod checks {
    //! The lines about the tools in a connection test.

    use super::{Check, Probe};
    use crate::device::DeviceKind;
    use crate::discover::{Requirement, ToolState};
    use crate::host::Listing;

    fn count(listing: &Listing, kind: DeviceKind, one: &str, more: &str) -> String {
        let devices = listing.devices.iter().filter(|device| device.kind == kind);
        match devices.count() {
            1 => format!("1 {one}"),
            count => format!("{count} {more}"),
        }
    }

    pub(super) fn of_tools(listing: &Listing, probe: &Probe) -> Vec<Check> {
        let line = |label, requirement, found: String| {
            let mut tools = listing.tools.iter();
            let status = tools.find(|status| status.requirement == requirement)?;
            let (ok, detail) = match &status.state {
                ToolState::Ready => (true, found),
                // Said once, in the line about the system.
                ToolState::Unsupported => return None,
                ToolState::Missing => (false, "Not found".to_owned()),
                ToolState::Failed(said) => (false, said.clone()),
            };
            let fix = status.fix.map(|fix| format!("{fix} on that machine"));
            Some(Check {
                label,
                ok,
                detail,
                fix,
            })
        };
        let shown = |path: &Option<std::path::PathBuf>| {
            path.as_ref()
                .map_or_else(String::new, |path| path.display().to_string())
        };
        // `<sdk>/platform-tools/adb`, `<sdk>/emulator/emulator`.
        let tool = probe.adb.as_ref().or(probe.emulator.as_ref());
        let sdk = tool.and_then(|tool| tool.parent()?.parent());
        let android = Check {
            label: "Android SDK",
            ok: sdk.is_some(),
            detail: sdk.map_or_else(|| "Not found".to_owned(), |sdk| sdk.display().to_string()),
            fix: sdk.is_none().then(|| {
                "Install Android Studio on that machine, or set ANDROID_HOME there".to_owned()
            }),
        };
        let simulators = count(listing, DeviceKind::IosSimulator, "simulator", "simulators");
        let avds = count(
            listing,
            DeviceKind::AndroidEmulator,
            "virtual device",
            "virtual devices",
        );
        [
            line("Xcode and simctl", Requirement::Xcode, shown(&probe.xcode)),
            line("iOS Simulators", Requirement::Simulator, simulators),
            Some(android),
            line("adb", Requirement::PlatformTools, shown(&probe.adb)),
            line("emulator", Requirement::Emulator, shown(&probe.emulator)),
            line("Virtual devices", Requirement::Avd, avds),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// Why a machine cannot be used, and what to do about it.
fn trouble(name: &str, err: &std::io::Error) -> (String, String) {
    let ssh = |tail: &str| {
        // `ssh` takes the port as an option.
        Target::parse(name).map_or_else(
            |_| format!("{tail} {name}"),
            |target| match target.port {
                Some(port) => format!("{tail} -p {port} {}", target.destination()),
                None => format!("{tail} {}", target.destination()),
            },
        )
    };
    match ssh_error(err) {
        Some(SshError::NeedsLogin { detail, .. }) if detail.to_lowercase().contains("host key") => (
            format!("The host key of {name} is not known here, or it changed ({detail})"),
            format!(
                "Run `{}` once in a terminal and check the key it shows",
                ssh("ssh")
            ),
        ),
        Some(SshError::NeedsLogin { detail, .. }) => (
            format!("{name} did not accept a key ({detail})"),
            format!(
                "OpenThrottle never asks for a password. Run `{}` in a terminal, or add your key to \
                 the SSH agent",
                ssh("ssh-copy-id")
            ),
        ),
        Some(SshError::Spawn(..)) => (err.to_string(), "Install OpenSSH on this computer".to_owned()),
        Some(_) => (
            err.to_string(),
            "Check the name or alias, and that the machine is on and allows remote login (on a Mac: \
             System Settings › General › Sharing)"
                .to_owned(),
        ),
        None => (
            format!("{name} answered, but its tools could not be looked for: {err}"),
            format!("Run `{}` in a terminal and see what it says", ssh("ssh")),
        ),
    }
}

// The other machine is this one here, and it is always a Unix one.
#[cfg(all(test, unix))]
mod tests;
