//! The version this binary was built as, its release track and how it was installed.
//!
//! One place, so `otd`, `ot`, `ot-mcp` and the app agree. A release build sets `OT_VERSION` (and
//! optionally `OT_TRACK`) in the environment of the `cargo` that builds it; any other build reports
//! the workspace version with `-dev` and the `dev` track.
//!
//! Only the binaries read those two variables, and hand them to [`stamp`] first thing in `main`.
//! No library may: rustc records them in the crate that reads them, so each release would rebuild
//! that crate and everything above it (plan 01a2a953).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// What an unstamped binary reports: the workspace version, marked `-dev`.
const DEV_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-dev");

static STAMP: Stamp = Stamp::new();

/// Where an install gets its releases from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Track {
    Stable,
    Nightly,
    Dev,
}

/// How this copy of apex was put on the machine, and so how it updates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum InstallMethod {
    /// The DMG's app bundle.
    Dmg,
    /// `brew install --cask`.
    Homebrew,
    /// `install.sh` / `install.ps1`, which leave a marker file ([`script_marker_path`]).
    Script,
    /// winget, Scoop, a Linux package, Nix, …: updated by that manager.
    PackageManager { name: String },
    /// `cargo run`, `dx serve` or a build in a checkout.
    Source,
    /// None of the above.
    Unknown,
}

/// The release a binary was built as, set at most once. Until then it reads as a dev build, and
/// that fallback is never stored, so a read before the stamp cannot hide it from later reads.
struct Stamp(OnceLock<(String, Track)>);

impl Stamp {
    const fn new() -> Self {
        Self(OnceLock::new())
    }

    /// Only the first version given counts; a missing or blank one leaves the dev fallback.
    fn set(&self, version: Option<&str>, track: Option<&str>) {
        let version = version.map_or("", |v| v.trim().trim_start_matches('v'));
        if version.is_empty() {
            return;
        }
        self.0
            .get_or_init(|| (version.to_owned(), track_from(version, track)));
    }

    fn is_set(&self) -> bool {
        self.0.get().is_some()
    }

    fn version(&self) -> &str {
        self.0.get().map_or(DEV_VERSION, |(version, _)| version)
    }

    fn track(&self) -> Track {
        self.0.get().map_or(Track::Dev, |(_, track)| *track)
    }
}

/// Record the release this binary was built as. Every binary calls it as the first statement of
/// `main`, before clap reads [`version_str`] and before any thread starts, with the
/// `OT_VERSION` and `OT_TRACK` it was compiled with. Without it the binary is a dev build, and
/// `otd` on the `dev` track never updates itself.
pub fn stamp(version: Option<&str>, track: Option<&str>) {
    STAMP.set(version, track);
}

/// The release version this binary reports: the stamped `OT_VERSION`, else `<cargo version>-dev`.
pub fn version() -> String {
    version_str().to_owned()
}

/// The release track this binary was built for.
pub fn track() -> Track {
    STAMP.track()
}

/// [`version`] as a `&'static str`, for clap's `version =`.
pub fn version_str() -> &'static str {
    STAMP.version()
}

fn track_from(version: &str, track: Option<&str>) -> Track {
    if version.ends_with("-dev") {
        return Track::Dev;
    }
    match track.map(|t| t.trim().to_ascii_lowercase()).as_deref() {
        Some("nightly") => Track::Nightly,
        Some("dev") => Track::Dev,
        _ => Track::Stable,
    }
}

/// The file the install scripts write, holding the word `script`: `~/.openthrottle/apex/install-method`.
pub fn script_marker_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(
        PathBuf::from(home)
            .join(".openthrottle")
            .join("apex")
            .join("install-method"),
    )
}

/// What [`detect_install_method`] looks at, so a test can give it any machine.
#[derive(Clone, Debug)]
pub struct InstallProbe<'a> {
    /// The running executable, symlinks resolved when they could be.
    pub exe: &'a Path,
    /// The marker file's text, when it exists.
    pub marker: Option<&'a str>,
    /// Whether Homebrew has a record of the `openthrottle` cask (a Caskroom folder).
    pub brew_cask_present: bool,
}

/// How this install was made, from the executable's path and the marker.
pub fn detect_install_method(probe: &InstallProbe<'_>) -> InstallMethod {
    let path = probe.exe.to_string_lossy().replace('\\', "/");
    let in_bundle = path.contains(".app/Contents/");
    if path.contains("/Caskroom/") || path.contains("/Cellar/") {
        return InstallMethod::Homebrew;
    }
    if path.contains("/target.noindex/")
        || path.contains("/target/debug/")
        || path.contains("/target/release/")
    {
        return InstallMethod::Source;
    }
    // An app bundle is never a script install, even with a marker left by one beside it.
    if !in_bundle && probe.marker.is_some_and(|m| m.trim() == "script") {
        return InstallMethod::Script;
    }
    if in_bundle {
        return if probe.brew_cask_present {
            InstallMethod::Homebrew
        } else {
            InstallMethod::Dmg
        };
    }
    let lower = path.to_ascii_lowercase();
    let manager = if lower.contains("/nix/store/") {
        Some("nix")
    } else if lower.contains("/scoop/") {
        Some("scoop")
    } else if lower.contains("/winget/") || lower.contains("/microsoft/winget") {
        Some("winget")
    } else if path.starts_with("/usr/bin/")
        || path.starts_with("/usr/lib/")
        || path.starts_with("/opt/openthrottle/")
    {
        Some("system")
    } else {
        None
    };
    match manager {
        Some(name) => InstallMethod::PackageManager {
            name: name.to_owned(),
        },
        None if !STAMP.is_set() => InstallMethod::Source,
        None => InstallMethod::Unknown,
    }
}

/// How the running executable was installed, reading the marker and the Homebrew record.
pub fn install_method() -> InstallMethod {
    let Ok(exe) = std::env::current_exe() else {
        return InstallMethod::Unknown;
    };
    let exe = exe.canonicalize().unwrap_or(exe);
    let marker = script_marker_path().and_then(|p| std::fs::read_to_string(p).ok());
    let brew_cask_present = [
        "/opt/homebrew/Caskroom/openthrottle",
        "/usr/local/Caskroom/openthrottle",
    ]
    .iter()
    .any(|p| Path::new(p).exists());
    detect_install_method(&InstallProbe {
        exe: &exe,
        marker: marker.as_deref(),
        brew_cask_present,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe<'a>(exe: &'a str, marker: Option<&'a str>, brew: bool) -> InstallProbe<'a> {
        InstallProbe {
            exe: Path::new(exe),
            marker,
            brew_cask_present: brew,
        }
    }

    #[test]
    fn a_marker_never_turns_an_app_bundle_into_a_script_install() {
        let exe = "/Applications/OpenThrottle.app/Contents/MacOS/otd";
        let p = probe(exe, Some("script\n"), false);
        assert_eq!(detect_install_method(&p), InstallMethod::Dmg);
    }

    fn stamped(version: Option<&str>, track: Option<&str>) -> (String, Track) {
        let stamp = Stamp::new();
        stamp.set(version, track);
        (stamp.version().to_owned(), stamp.track())
    }

    fn dev() -> (String, Track) {
        let version = format!("{}-dev", env!("CARGO_PKG_VERSION"));
        (version, Track::Dev)
    }

    #[test]
    fn stamped_version_wins_and_drops_a_v() {
        assert_eq!(stamped(Some("1.2.3"), None).0, "1.2.3");
        assert_eq!(stamped(Some("v1.2.3"), None).0, "1.2.3");
    }

    #[test]
    fn no_stamp_is_a_dev_build() {
        assert_eq!(stamped(None, None), dev());
        assert_eq!(stamped(None, Some("nightly")), dev());
        assert_eq!(stamped(Some("  "), Some("nightly")), dev());
    }

    #[test]
    fn a_release_is_stable_unless_it_says_otherwise() {
        assert_eq!(stamped(Some("1.2.3"), None).1, Track::Stable);
        assert_eq!(stamped(Some("1.2.3"), Some("Nightly")).1, Track::Nightly);
        assert_eq!(stamped(Some("1.2.3-dev"), Some("nightly")).1, Track::Dev);
    }

    #[test]
    fn a_read_before_the_stamp_does_not_hide_it() {
        let stamp = Stamp::new();
        assert_eq!((stamp.version().to_owned(), stamp.track()), dev());
        stamp.set(Some("v1.2.3"), Some("nightly"));
        assert_eq!((stamp.version(), stamp.track()), ("1.2.3", Track::Nightly));
        stamp.set(Some("v9.9.9"), None);
        assert_eq!((stamp.version(), stamp.track()), ("1.2.3", Track::Nightly));
    }

    /// The process-wide stamp. No other test here may read `STAMP` for an unknown path.
    #[test]
    fn a_stamp_before_the_first_read_is_what_every_reader_sees() {
        stamp(Some("v1.2.3"), Some("nightly"));
        assert_eq!(version_str(), "1.2.3");
        assert_eq!(version(), "1.2.3");
        assert_eq!(track(), Track::Nightly);
    }

    #[test]
    fn dmg_in_applications() {
        let p = probe(
            "/Applications/OpenThrottle.app/Contents/MacOS/otd",
            None,
            false,
        );
        assert_eq!(detect_install_method(&p), InstallMethod::Dmg);
    }

    #[test]
    fn homebrew_caskroom_path() {
        let p = probe(
            "/opt/homebrew/Caskroom/openthrottle/1.2.3/OpenThrottle.app/Contents/MacOS/otd",
            None,
            true,
        );
        assert_eq!(detect_install_method(&p), InstallMethod::Homebrew);
    }

    #[test]
    fn homebrew_receipt_for_a_copied_bundle() {
        let p = probe(
            "/Applications/OpenThrottle.app/Contents/MacOS/otd",
            None,
            true,
        );
        assert_eq!(detect_install_method(&p), InstallMethod::Homebrew);
    }

    #[test]
    fn script_marker() {
        let p = probe("/home/me/.local/bin/otd", Some("script\n"), false);
        assert_eq!(detect_install_method(&p), InstallMethod::Script);
    }

    #[test]
    fn dev_build_in_a_checkout() {
        let p = probe("/work/apex/target.noindex/debug/otd", None, false);
        assert_eq!(detect_install_method(&p), InstallMethod::Source);
    }

    #[test]
    fn package_managers() {
        let p = probe("/nix/store/abc-openthrottle/bin/otd", None, false);
        assert_eq!(
            detect_install_method(&p),
            InstallMethod::PackageManager {
                name: "nix".to_owned()
            }
        );
    }

    #[test]
    fn serializes_as_a_tagged_object() {
        let json = serde_json::to_string(&InstallMethod::PackageManager {
            name: "scoop".into(),
        })
        .unwrap();
        assert_eq!(json, r#"{"kind":"package-manager","name":"scoop"}"#);
        assert_eq!(serde_json::to_string(&Track::Dev).unwrap(), r#""dev""#);
    }
}
