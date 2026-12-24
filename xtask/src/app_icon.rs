//! `cargo xtask app-icon [--check]`: a prebuilt copy of the compiled Icon Composer icon.
//!
//! Xcode 26's `actool` crashes compiling `AppIcon.icon` on a host older than macOS 26 (its
//! frameworks only exist there). The compiled result is committed under `AppIcon.compiled/`, so an
//! older host can still ship the Liquid Glass icon. `source.sha256` hashes the `.icon` sources, so
//! `--check` can tell a stale copy without `actool` (and on Linux).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use sha2::{Digest, Sha256};

use crate::{Mode, apple, workspace};

/// The Icon Composer source, relative to the repository root.
pub(crate) const ICON_SOURCE: &str = "applications/app/assets/AppIcon.icon";
/// The committed compiled copy, relative to the repository root.
pub(crate) const COMPILED: &str = "applications/app/assets/AppIcon.compiled";
/// What `actool` writes that is kept, and the name the partial Info.plist is kept under.
const ASSETS_CAR: &str = "Assets.car";
const ICNS: &str = "AppIcon.icns";
const INFO_PLIST: &str = "icon-info.plist";
const HASH_FILE: &str = "source.sha256";
/// The oldest macOS whose `actool` can compile the `.icon`.
const MIN_HOST_MAJOR: u32 = 26;

/// Compile `icon` with `actool` into `resources`, writing the partial Info.plist to `partial`.
/// The one place the arguments live, for this module and `package-dioxus`.
pub(crate) fn run_actool(icon: &Path, resources: &Path, partial: &Path) -> anyhow::Result<()> {
    workspace::run(
        Command::new("xcrun")
            .arg("actool")
            .arg(icon)
            .arg("--compile")
            .arg(resources)
            .args(["--platform", "macosx"])
            .args(["--minimum-deployment-target", apple::MACOS_MIN])
            .args(["--app-icon", "AppIcon"])
            .arg("--output-partial-info-plist")
            .arg(partial),
    )
}

/// This host's macOS major version, or `None` off macOS or when it cannot be read.
pub(crate) fn host_macos_major() -> Option<u32> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .ok()?;
    parse_major(&String::from_utf8_lossy(&out.stdout))
}

/// The major version in a `sw_vers -productVersion` line (`15.7.1` is 15), or `None`.
fn parse_major(version: &str) -> Option<u32> {
    version.trim().split('.').next()?.parse().ok()
}

/// Where `package-dioxus` gets the compiled icon.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum IconSource {
    /// Run `actool` on `AppIcon.icon`.
    Actool,
    /// Copy the committed `AppIcon.compiled/`; the host's `actool` cannot compile the icon.
    Prebuilt,
}

/// `actool` on macOS 26 or later; the prebuilt copy on an older host, and when the version is
/// unknown (an `actool` that crashes costs a whole release run).
pub(crate) fn icon_source(major: Option<u32>) -> IconSource {
    if major.is_some_and(|m| m >= MIN_HOST_MAJOR) {
        IconSource::Actool
    } else {
        IconSource::Prebuilt
    }
}

/// Copy the committed `Assets.car` and `AppIcon.icns` into `resources` and the committed
/// `icon-info.plist` to `partial`, after checking the copy matches `AppIcon.icon`.
pub(crate) fn use_prebuilt(root: &Path, resources: &Path, partial: &Path) -> anyhow::Result<()> {
    check(root)?;
    let dir = root.join(COMPILED);
    for name in [ASSETS_CAR, ICNS] {
        fs::copy(dir.join(name), resources.join(name))
            .with_context(|| format!("copying {COMPILED}/{name}"))?;
    }
    fs::copy(dir.join(INFO_PLIST), partial)
        .with_context(|| format!("copying {COMPILED}/{INFO_PLIST}"))?;
    Ok(())
}

/// Whether this host's `actool` can compile the `.icon`.
pub(crate) fn host_can_compile() -> bool {
    icon_source(host_macos_major()) == IconSource::Actool
}

pub(crate) fn run(root: &Path, mode: Mode) -> anyhow::Result<()> {
    match mode {
        Mode::Write => write(root),
        Mode::Check => check(root),
    }
}

fn write(root: &Path) -> anyhow::Result<()> {
    if !host_can_compile() {
        bail!(
            "`actool` crashes compiling AppIcon.icon on a host older than macOS {MIN_HOST_MAJOR} \
             (this host is {}); run `cargo xtask app-icon` on a Mac running macOS \
             {MIN_HOST_MAJOR} or later",
            host_macos_major().map_or_else(|| "not macOS".to_owned(), |v| format!("macOS {v}"))
        );
    }
    let staged = tempfile::tempdir().context("staging the compiled icon")?;
    let resources = staged.path().join("Resources");
    fs::create_dir_all(&resources)?;
    let partial = staged.path().join(INFO_PLIST);
    run_actool(&root.join(ICON_SOURCE), &resources, &partial)?;
    let out = root.join(COMPILED);
    fs::create_dir_all(&out)?;
    for (from, name) in [
        (resources.join(ASSETS_CAR), ASSETS_CAR),
        (resources.join(ICNS), ICNS),
        (partial, INFO_PLIST),
    ] {
        fs::copy(&from, out.join(name))
            .with_context(|| format!("copying {} from actool's output", from.display()))?;
    }
    let hash = source_hash(&root.join(ICON_SOURCE))?;
    fs::write(out.join(HASH_FILE), format!("{hash}\n"))?;
    println!("wrote {COMPILED}");
    Ok(())
}

fn check(root: &Path) -> anyhow::Result<()> {
    const FIX: &str = "run `cargo xtask app-icon` on a Mac running macOS 26 or later and commit \
                       the result";
    let dir = root.join(COMPILED);
    for name in [ASSETS_CAR, ICNS, INFO_PLIST, HASH_FILE] {
        if !dir.join(name).is_file() {
            bail!("{COMPILED}/{name} is missing: {FIX}");
        }
    }
    let committed = fs::read_to_string(dir.join(HASH_FILE))?;
    let actual = source_hash(&root.join(ICON_SOURCE))?;
    if committed.trim() != actual {
        bail!("{COMPILED} is stale: {ICON_SOURCE} changed since it was compiled: {FIX}");
    }
    println!("{COMPILED} is up to date");
    Ok(())
}

/// SHA-256 (hex) over the `.icon` folder's files: each one's relative path and bytes, in sorted
/// path order.
pub(crate) fn source_hash(dir: &Path) -> anyhow::Result<String> {
    let mut files = Vec::new();
    collect(dir, dir, &mut files)?;
    files.sort();
    let mut hasher = Sha256::new();
    for (rel, path) in files {
        let bytes = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        hasher.update((rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn collect(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> anyhow::Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.is_dir() {
            collect(base, &path, out)?;
        } else {
            let rel = path
                .strip_prefix(base)?
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((rel, path));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        for (name, body) in files {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(path, body).expect("write");
        }
        dir
    }

    fn hash(files: &[(&str, &str)]) -> String {
        source_hash(tree(files).path()).expect("hash")
    }

    #[test]
    fn the_hash_is_stable_across_file_order() {
        let a = hash(&[("icon.json", "{}"), ("Assets/a.png", "x"), ("b", "y")]);
        let b = hash(&[("b", "y"), ("Assets/a.png", "x"), ("icon.json", "{}")]);
        assert_eq!(a, b);
    }

    #[test]
    fn the_hash_changes_with_a_files_bytes() {
        assert_ne!(
            hash(&[("icon.json", "{}"), ("a", "x")]),
            hash(&[("icon.json", "{}"), ("a", "y")])
        );
    }

    #[test]
    fn the_hash_changes_with_a_files_name() {
        assert_ne!(
            hash(&[("icon.json", "{}"), ("a", "x")]),
            hash(&[("icon.json", "{}"), ("b", "x")])
        );
    }

    #[test]
    fn content_cannot_move_between_files_unnoticed() {
        assert_ne!(
            hash(&[("a", "xb"), ("c", "")]),
            hash(&[("a", "x"), ("bc", "")])
        );
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;

    #[test]
    fn parses_the_major_version() {
        assert_eq!(parse_major("26.0\n"), Some(26));
        assert_eq!(parse_major("15.7.1"), Some(15));
        assert_eq!(parse_major("27.2.1"), Some(27));
        assert_eq!(parse_major("garbage"), None);
        assert_eq!(parse_major(""), None);
    }

    #[test]
    fn picks_actool_only_on_26_or_later() {
        assert_eq!(icon_source(parse_major("26.0")), IconSource::Actool);
        assert_eq!(icon_source(parse_major("27.2.1")), IconSource::Actool);
        assert_eq!(icon_source(parse_major("15.7.1")), IconSource::Prebuilt);
        assert_eq!(icon_source(parse_major("garbage")), IconSource::Prebuilt);
    }
}
