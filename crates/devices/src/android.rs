//! `adb` and `emulator`: reading what they print.

use std::path::Path;

use crate::discover::ini_value;
use crate::run::Invocation;

/// The names in what `emulator -list-avds` printed. Some versions print log lines among them, which
/// no AVD name can look like.
pub(crate) fn parse_avds(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && line
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        })
        .map(str::to_owned)
        .collect()
}

/// What an AVD's `config.ini` says about it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AvdSettings {
    pub name: Option<String>,
    pub os_version: Option<String>,
    pub foldable: Option<bool>,
}

pub(crate) fn avd_settings(config: &str) -> AvdSettings {
    // `system-images/android-36/google_apis_playstore/arm64-v8a/`, with `\` on Windows. A minor release
    // is `android-36.1`; a preview has its codename.
    let os_version = ini_value(config, "image.sysdir.1")
        .or_else(|| ini_value(config, "target"))
        .and_then(|image| {
            image
                .split(['/', '\\'])
                .find_map(|part| part.strip_prefix("android-"))
        })
        .map(release);
    AvdSettings {
        name: ini_value(config, "avd.ini.displayname").map(str::to_owned),
        os_version,
        foldable: Some(ini_value(config, "hw.sensor.hinge") == Some("yes")),
    }
}

/// The Android version of an API level: "16" for 36.
fn release(api: &str) -> String {
    let level = api
        .split(['.', '-'])
        .next()
        .and_then(|level| level.parse::<u32>().ok());
    match level {
        Some(level @ 33..=36) => (level - 20).to_string(),
        Some(32) => "12L".to_owned(),
        Some(level @ 30..=31) => (level - 19).to_string(),
        Some(29) => "10".to_owned(),
        Some(28) => "9".to_owned(),
        Some(level) => format!("API {level}"),
        None => api.to_owned(),
    }
}

/// How `adb` is connected to a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    Ready,
    Offline,
    /// The phone has not allowed this computer.
    Unauthorized,
    /// Linux: the user may not open the USB device.
    NoPermissions,
    /// `recovery`, `bootloader` and the like: Android is not running.
    Other(String),
}

impl Link {
    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "device" => Self::Ready,
            "offline" | "connecting" => Self::Offline,
            "unauthorized" | "authorizing" => Self::Unauthorized,
            "no" => Self::NoPermissions,
            "recovery" | "rescue" | "sideload" | "bootloader" | "host" => {
                Self::Other(word.to_owned())
            }
            _ => return None,
        })
    }

    /// Why a phone linked like this cannot be used, and what to do.
    pub(crate) fn problem(&self) -> Option<String> {
        match self {
            Self::Ready => None,
            Self::Offline => {
                Some("The phone does not answer: unlock it, or plug it in again".to_owned())
            }
            Self::Unauthorized => {
                Some("Unlock the phone and allow USB debugging from this computer".to_owned())
            }
            Self::NoPermissions => Some(
                "This user may not open the USB device: add Android's udev rules, then plug it in again"
                    .to_owned(),
            ),
            Self::Other(mode) => Some(format!("The phone is in {mode} mode: restart it")),
        }
    }
}

/// One line of `adb devices -l`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Connected {
    pub serial: String,
    pub link: Link,
    pub model: Option<String>,
}

impl Connected {
    pub(crate) fn is_emulator(&self) -> bool {
        self.serial.starts_with("emulator-")
    }
}

pub(crate) fn parse_devices(text: &str) -> Vec<Connected> {
    text.lines()
        .filter(|line| !line.starts_with('*') && !line.starts_with("List of devices"))
        .filter_map(|line| {
            // The serial is all before the state: one found over Wi-Fi can have a space in it.
            let words: Vec<&str> = line.split_whitespace().collect();
            let (at, link) = words
                .iter()
                .enumerate()
                .skip(1)
                .find_map(|(at, word)| Some((at, Link::parse(word)?)))?;
            Some(Connected {
                serial: words[..at].join(" "),
                link,
                model: words[at..]
                    .iter()
                    .find_map(|word| word.strip_prefix("model:"))
                    .map(|model| model.replace('_', " ")),
            })
        })
        .collect()
}

/// Asks a running device for [`Properties`].
pub(crate) fn properties_of(adb: &Path, serial: &str) -> Invocation {
    Invocation::new(
        adb,
        &[
            "-s",
            serial,
            "shell",
            "getprop ro.build.version.release; getprop sys.boot_completed; \
             pm has-feature android.hardware.sensor.hinge_angle",
        ],
    )
}

/// What a running device says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Properties {
    pub os_version: Option<String>,
    pub booted: bool,
    pub foldable: Option<bool>,
}

pub(crate) fn parse_properties(text: &str) -> Properties {
    let mut lines = text.lines().map(str::trim);
    Properties {
        os_version: lines
            .next()
            .filter(|line| !line.is_empty())
            .map(str::to_owned),
        booted: lines.next() == Some("1"),
        // Anything else is `pm` failing, as it does until Android has started.
        foldable: lines.next().and_then(|line| line.parse().ok()),
    }
}

/// The AVD an emulator runs, from `adb emu avd name`: the name, then `OK`.
pub(crate) fn parse_avd_name(text: &str) -> Option<String> {
    let mut lines = text.lines().map(str::trim);
    let name = lines.next().filter(|name| !name.is_empty())?;
    (lines.next() == Some("OK")).then(|| name.to_owned())
}

/// Prints a device's screen as a PNG in base64, as [`crate::Output`] is text.
pub(crate) fn screenshot(adb: &Path, serial: &str) -> Invocation {
    Invocation::new(adb, &["-s", serial, "shell", "screencap -p | base64"])
}

/// Folds or unfolds an emulator, through its console.
pub(crate) fn fold(adb: &Path, serial: &str, folded: bool) -> Invocation {
    let change = if folded { "fold" } else { "unfold" };
    Invocation::new(adb, &["-s", serial, "emu", change])
}

/// What an emulator's console answered. `adb` succeeds whatever it was.
pub(crate) fn console_answer(text: &str) -> Result<(), String> {
    let last = text.lines().map(str::trim).rfind(|line| !line.is_empty());
    match last {
        Some("OK") => Ok(()),
        Some(said) => Err(said.trim_start_matches("KO:").trim().to_owned()),
        None => Err("the emulator did not answer".to_owned()),
    }
}

/// Starts an AVD with no window. Without `-gpu host` a headless emulator draws in software, which is
/// far slower (docs/devices.md).
pub(crate) fn start(emulator: &Path, avd: &str, gpu: bool) -> Invocation {
    Invocation::new(
        emulator,
        &[
            "-avd",
            avd,
            "-no-window",
            "-no-boot-anim",
            "-gpu",
            if gpu { "host" } else { "auto" },
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avd_names_are_read_without_the_log_lines_around_them() {
        assert_eq!(
            parse_avds(include_str!("fixtures/emulator_list_avds.txt")),
            ["Medium_Phone_API_36.0"]
        );
        let noisy =
            "INFO    | Storing crashdata in: /tmp/x, detection is enabled\nPixel_8\r\n\nFold-1\n";
        assert_eq!(parse_avds(noisy), ["Pixel_8", "Fold-1"]);
    }

    #[test]
    fn an_avds_settings_name_it_and_its_android_version() {
        let settings = avd_settings(include_str!("fixtures/avd_config.ini"));
        assert_eq!(
            settings,
            AvdSettings {
                name: Some("Medium Phone API 36.0".to_owned()),
                os_version: Some("16".to_owned()),
                foldable: Some(false),
            }
        );
        let fold =
            avd_settings("hw.sensor.hinge=yes\nimage.sysdir.1=system-images\\android-34\\x\\\n");
        assert_eq!(fold.foldable, Some(true));
        assert_eq!(fold.os_version.as_deref(), Some("14"));
    }

    #[test]
    fn the_console_says_whether_it_did_it() {
        assert_eq!(console_answer("OK\r\n"), Ok(()));
        assert_eq!(
            console_answer("KO: unknown command, try 'help'\n"),
            Err("unknown command, try 'help'".to_owned())
        );
        assert!(console_answer("").is_err());
    }

    #[test]
    fn api_levels_become_android_versions() {
        for (api, version) in [
            ("28", "9"),
            ("29", "10"),
            ("30", "11"),
            ("31", "12"),
            ("32", "12L"),
            ("33", "13"),
            ("36.1", "16"),
            ("34-ext8", "14"),
            ("41", "API 41"),
            ("Baklava", "Baklava"),
        ] {
            assert_eq!(release(api), version);
        }
    }

    #[test]
    fn a_recorded_emulator_line_is_read() {
        assert_eq!(
            parse_devices(include_str!("fixtures/adb_devices_emulator.txt")),
            [Connected {
                serial: "emulator-5554".to_owned(),
                link: Link::Ready,
                model: Some("sdk gphone64 arm64".to_owned()),
            }]
        );
    }

    /// Written by hand from adb's format, as no phone was at hand to record.
    #[test]
    fn phones_are_read_in_every_state() {
        let devices = parse_devices(include_str!("fixtures/adb_devices_mixed.txt"));
        let seen: Vec<_> = devices
            .iter()
            .map(|d| (d.serial.as_str(), &d.link, d.model.as_deref()))
            .collect();
        assert_eq!(
            seen,
            [
                ("emulator-5554", &Link::Ready, Some("sdk gphone64 arm64")),
                ("emulator-5556", &Link::Offline, None),
                ("38281FDJH00ABC", &Link::Ready, Some("Pixel 8")),
                ("R5CT10ABCDE", &Link::Unauthorized, None),
                ("0123456789ABCDEF", &Link::NoPermissions, None),
                (
                    "adb-R5CT10-x1 (2)._adb-tls-connect._tcp",
                    &Link::Ready,
                    Some("SM S908B")
                ),
            ]
        );
        assert!(devices[1].is_emulator() && !devices[2].is_emulator());
    }

    #[test]
    fn a_starting_device_is_not_booted() {
        assert_eq!(
            parse_properties("16\n1\nfalse\n"),
            Properties {
                os_version: Some("16".to_owned()),
                booted: true,
                foldable: Some(false),
            }
        );
        assert_eq!(
            parse_properties("16\n\ncmd: Can't find service: package\n"),
            Properties {
                os_version: Some("16".to_owned()),
                booted: false,
                foldable: None,
            }
        );
    }

    #[test]
    fn an_emulator_names_its_avd() {
        assert_eq!(
            parse_avd_name("Medium_Phone_API_36.0\r\nOK\r\n").as_deref(),
            Some("Medium_Phone_API_36.0")
        );
        assert_eq!(parse_avd_name("error: could not connect\n"), None);
    }
}
