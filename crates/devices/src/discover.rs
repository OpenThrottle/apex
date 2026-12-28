//! Finding Xcode and the Android SDK, and saying what to install when they are not there.

use std::path::{Path, PathBuf};

/// The platform whose install locations are searched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Linux,
    Windows,
}

impl Os {
    /// The platform this build runs on.
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// What the search needs from the machine, passed in so it is testable.
#[derive(Clone, Debug)]
pub struct Environment {
    pub os: Os,
    pub home: Option<PathBuf>,
    /// The folders of `PATH`.
    pub path: Vec<PathBuf>,
    /// macOS: the developer folders Xcode may be at, in preference order.
    pub developer_dirs: Vec<PathBuf>,
    /// The values of `ANDROID_HOME` and `ANDROID_SDK_ROOT`, in that order.
    pub android_sdks: Vec<PathBuf>,
    /// The folders the environment names for Android virtual devices.
    pub avd_dirs: Vec<PathBuf>,
    /// Windows: the value of `LocalAppData`.
    pub local_app_data: Option<PathBuf>,
    /// Linux: the folder of the graphics devices.
    pub dri: PathBuf,
}

impl Environment {
    /// This machine's.
    #[must_use]
    pub fn current() -> Self {
        let var = |name: &str| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        Self {
            os: Os::current(),
            home: var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }),
            path: std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default(),
            // The link is what `xcode-select --switch` sets.
            developer_dirs: var("DEVELOPER_DIR")
                .into_iter()
                .chain(std::fs::read_link("/var/db/xcode_select_link").ok())
                .chain([PathBuf::from("/Applications/Xcode.app/Contents/Developer")])
                .collect(),
            android_sdks: ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
                .into_iter()
                .filter_map(var)
                .collect(),
            avd_dirs: var("ANDROID_AVD_HOME")
                .into_iter()
                .chain(var("ANDROID_USER_HOME").map(|dir| dir.join("avd")))
                .chain(var("ANDROID_SDK_HOME").map(|dir| dir.join("avd")))
                .chain(var("ANDROID_SDK_HOME").map(|dir| dir.join(".android/avd")))
                .collect(),
            local_app_data: var("LocalAppData"),
            dri: PathBuf::from("/dev/dri"),
        }
    }

    /// The Android SDK folders to look in, in preference order.
    fn sdk_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = self.android_sdks.clone();
        match self.os {
            Os::MacOs => dirs.extend(
                self.home
                    .iter()
                    .map(|home| home.join("Library/Android/sdk")),
            ),
            Os::Linux => dirs.extend(self.home.iter().map(|home| home.join("Android/Sdk"))),
            Os::Windows => dirs.extend(
                self.local_app_data
                    .iter()
                    .map(|local| local.join("Android/Sdk")),
            ),
        }
        dirs
    }

    /// An SDK tool: in an SDK's `folder`, else on `PATH`.
    fn sdk_tool(&self, folder: &str, tool: &str) -> Option<PathBuf> {
        let file = if self.os == Os::Windows {
            format!("{tool}.exe")
        } else {
            tool.to_owned()
        };
        self.sdk_dirs()
            .iter()
            .map(|sdk| sdk.join(folder))
            .chain(self.path.iter().cloned())
            .map(|dir| dir.join(&file))
            .find(|path| path.is_file())
    }

    /// Whether an emulator can draw on the graphics card. Only a Linux host is known to go without.
    fn has_gpu(&self) -> bool {
        self.os != Os::Linux
            || std::fs::read_dir(&self.dri).is_ok_and(|entries| {
                entries
                    .flatten()
                    .any(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
            })
    }
}

/// The tools found on a machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tools {
    pub os: Os,
    /// Xcode's developer folder, one that has `simctl`. The Command Line Tools alone do not.
    pub xcode: Option<PathBuf>,
    pub adb: Option<PathBuf>,
    pub emulator: Option<PathBuf>,
    /// Whether an emulator can draw on the graphics card.
    pub gpu: bool,
    /// On another machine: where otd's own helpers were put there. None on this machine, where they
    /// are inside otd.
    pub helpers: Option<Helpers>,
}

/// otd's own helpers on another machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Helpers {
    /// The program with the simulator helper in it ([`crate::simulator_helper`]), or why it is not there.
    pub simulator: Result<PathBuf, String>,
    /// The file `adb` pushes to Android devices.
    pub server: PathBuf,
}

/// Finds the tools and reads the settings of an Android virtual device.
pub trait Finder: Send + Sync {
    /// Never an error: a missing tool is a normal state.
    fn tools(&self) -> Tools;
    /// The text of the `config.ini` of the AVD called `name`.
    fn avd_config(&self, name: &str) -> Option<String>;
}

/// Looks on this machine's disk. It runs nothing: `xcrun` on a Mac without developer tools opens an
/// install dialog.
#[derive(Clone, Debug)]
pub struct SystemFinder {
    env: Environment,
}

impl SystemFinder {
    #[must_use]
    pub fn new() -> Self {
        Self::with_environment(Environment::current())
    }

    #[must_use]
    pub const fn with_environment(env: Environment) -> Self {
        Self { env }
    }
}

impl Default for SystemFinder {
    fn default() -> Self {
        Self::new()
    }
}

impl Finder for SystemFinder {
    fn tools(&self) -> Tools {
        let env = &self.env;
        let xcode = (env.os == Os::MacOs)
            .then(|| {
                env.developer_dirs
                    .iter()
                    .find(|dir| dir.join("usr/bin/simctl").is_file())
                    .cloned()
            })
            .flatten();
        Tools {
            os: env.os,
            xcode,
            adb: env.sdk_tool("platform-tools", "adb"),
            emulator: env.sdk_tool("emulator", "emulator"),
            gpu: env.has_gpu(),
            helpers: None,
        }
    }

    fn avd_config(&self, name: &str) -> Option<String> {
        let home = self.env.home.iter().map(|home| home.join(".android/avd"));
        self.env
            .avd_dirs
            .iter()
            .cloned()
            .chain(home)
            .find_map(|dir| {
                let pointer = std::fs::read_to_string(dir.join(format!("{name}.ini"))).ok()?;
                let folder = ini_value(&pointer, "path")
                    .map_or_else(|| dir.join(format!("{name}.avd")), PathBuf::from);
                std::fs::read_to_string(Path::new(&folder).join("config.ini")).ok()
            })
    }
}

/// The value of `key` in an Android `.ini` file, written `key=value` or `key = value`.
pub(crate) fn ini_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim() == key && !value.trim().is_empty()).then(|| value.trim())
    })
}

/// Something devices of a kind need.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Requirement {
    Xcode,
    /// At least one iOS Simulator.
    Simulator,
    /// `adb`.
    PlatformTools,
    /// The Android Emulator.
    Emulator,
    /// At least one Android virtual device.
    Avd,
}

/// Where a [`Requirement`] stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolState {
    Ready,
    Missing,
    /// This platform cannot have it.
    Unsupported,
    /// It is there and did not work; this is what it said.
    Failed(String),
}

/// A [`Requirement`], where it stands and what the user can do about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolStatus {
    pub requirement: Requirement,
    pub state: ToolState,
    /// What to do; none when it is ready.
    pub fix: Option<&'static str>,
}

impl ToolStatus {
    pub(crate) const fn new(requirement: Requirement, state: ToolState) -> Self {
        let fix = match (&state, requirement) {
            (ToolState::Ready, _) => None,
            (ToolState::Unsupported, _) => Some("iOS Simulators need a Mac with Xcode"),
            (ToolState::Missing, Requirement::Xcode) => Some("Install Xcode"),
            (ToolState::Failed(_), Requirement::Xcode) => {
                Some("Open Xcode once to finish installing it")
            }
            (_, Requirement::Simulator) => {
                Some("Add an iOS Simulator in Xcode › Settings › Components")
            }
            (ToolState::Missing, Requirement::PlatformTools) => {
                Some("Install Android SDK Platform-Tools")
            }
            (ToolState::Failed(_), Requirement::PlatformTools) => {
                Some("Update Android SDK Platform-Tools")
            }
            (ToolState::Missing, Requirement::Emulator) => Some("Install the Android Emulator"),
            (ToolState::Failed(_), Requirement::Emulator) => Some("Update the Android Emulator"),
            (_, Requirement::Avd) => Some("Create an AVD in Android Studio"),
        };
        Self {
            requirement,
            state,
            fix,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A machine with nothing installed, whose folders are all under `root`.
    fn env(os: Os, root: &Path) -> Environment {
        Environment {
            os,
            home: Some(root.join("home")),
            path: vec![root.join("bin")],
            developer_dirs: vec![root.join("clt"), root.join("Xcode")],
            android_sdks: Vec::new(),
            avd_dirs: Vec::new(),
            local_app_data: Some(root.join("local")),
            dri: root.join("dri"),
        }
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("create folder");
        std::fs::write(path, "").expect("write");
    }

    fn tools(env: &Environment) -> Tools {
        SystemFinder::with_environment(env.clone()).tools()
    }

    #[test]
    fn a_bare_machine_has_no_tools() {
        let dir = tempfile::tempdir().expect("temp dir");
        for os in [Os::MacOs, Os::Linux, Os::Windows] {
            let found = tools(&env(os, dir.path()));
            assert_eq!((found.xcode, found.adb, found.emulator), (None, None, None));
        }
    }

    #[test]
    fn command_line_tools_without_simctl_are_not_xcode() {
        let dir = tempfile::tempdir().expect("temp dir");
        touch(&dir.path().join("clt/usr/bin/git"));
        let env = env(Os::MacOs, dir.path());
        assert_eq!(tools(&env).xcode, None);
        touch(&dir.path().join("Xcode/usr/bin/simctl"));
        assert_eq!(tools(&env).xcode, Some(dir.path().join("Xcode")));
        let linux = Environment {
            os: Os::Linux,
            ..env
        };
        assert_eq!(tools(&linux).xcode, None);
    }

    #[test]
    fn the_sdk_is_found_in_each_platforms_default_folder() {
        for (os, adb) in [
            (Os::MacOs, "home/Library/Android/sdk/platform-tools/adb"),
            (Os::Linux, "home/Android/Sdk/platform-tools/adb"),
            (Os::Windows, "local/Android/Sdk/platform-tools/adb.exe"),
        ] {
            let dir = tempfile::tempdir().expect("temp dir");
            touch(&dir.path().join(adb));
            let found = tools(&env(os, dir.path()));
            assert_eq!(found.adb, Some(dir.path().join(adb)));
            assert_eq!(found.emulator, None);
        }
    }

    #[test]
    fn the_named_sdk_wins_over_the_default_one_and_path_comes_last() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let mut env = env(Os::Linux, root);
        touch(&root.join("bin/emulator"));
        assert_eq!(tools(&env).emulator, Some(root.join("bin/emulator")));
        touch(&root.join("home/Android/Sdk/emulator/emulator"));
        touch(&root.join("sdk/emulator/emulator"));
        env.android_sdks = vec![root.join("gone"), root.join("sdk")];
        assert_eq!(
            tools(&env).emulator,
            Some(root.join("sdk/emulator/emulator"))
        );
    }

    #[test]
    fn only_linux_without_a_render_device_has_no_gpu() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(tools(&env(Os::MacOs, dir.path())).gpu);
        assert!(!tools(&env(Os::Linux, dir.path())).gpu);
        touch(&dir.path().join("dri/renderD128"));
        assert!(tools(&env(Os::Linux, dir.path())).gpu);
    }

    #[test]
    fn an_avds_settings_are_read_where_its_pointer_file_says() {
        let dir = tempfile::tempdir().expect("temp dir");
        let avds = dir.path().join("home/.android/avd");
        let elsewhere = dir.path().join("Medium_Phone.avd");
        touch(&elsewhere.join("config.ini"));
        std::fs::write(elsewhere.join("config.ini"), "hw.ramSize = 2048\n").expect("write");
        touch(&avds.join("Phone.ini"));
        std::fs::write(
            avds.join("Phone.ini"),
            format!("path={}\ntarget=android-36\n", elsewhere.display()),
        )
        .expect("write");
        let finder = SystemFinder::with_environment(env(Os::Linux, dir.path()));
        assert_eq!(
            finder.avd_config("Phone").as_deref(),
            Some("hw.ramSize = 2048\n")
        );
        assert_eq!(finder.avd_config("Other"), None);
    }
}
