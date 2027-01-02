//! `ot cli install|uninstall|status`: put `ot` and `ot-mcp` on PATH as symlinks into the app
//! bundle (plan 9120e913, D7). `otd` is never linked.
//!
//! The filesystem logic is in plain functions that take the bundle directory, the target
//! directory, the PATH string and the home directory as arguments, and read no globals, so the
//! tests run in a temp dir. [`run`] is the thin shell that supplies the real ones.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Args as ClapArgs, Subcommand};
use serde::Serialize;

use ot_client::{PathInfo, ShadowKind};

use crate::daemon::{Where, probe};
use crate::os::{is_link, link as make_link, link_name, read_link};

/// The binaries linked. Never `otd`: the daemon is started by the app, and a link to it on PATH
/// would invite a second one.
pub(crate) const LINKED: [&str; 2] = ["ot", "ot-mcp"];

/// The exit code of `install` and `uninstall` when the target directory is not writable by this
/// user. The app reruns the same command with administrator rights when it sees it. (77 is
/// `EX_NOPERM` in `sysexits.h`; no other `ot` command uses it.)
pub(crate) const EXIT_NEEDS_ADMIN: i32 = 77;

const EXIT_HELP: &str = "\
EXIT CODES
  0   done (including: nothing to do)
  1   failed or refused
  77  the directory is not writable by you; rerun with administrator rights (the app does)";

#[derive(Debug, ClapArgs)]
pub(crate) struct Common {
    #[command(flatten)]
    at: Where,
    /// The directory for the links. Default: `~/.local/bin` when the daemon's PATH has it, else
    /// `/usr/local/bin`.
    #[arg(long, value_name = "DIR")]
    dir: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// Link `ot` and `ot-mcp` from the app bundle into a directory on PATH. Does nothing,
    /// successfully, for a link that is already right. Refuses to replace a file, or a link that
    /// does not point into an OpenThrottle app, unless `--force`.
    #[command(after_help = EXIT_HELP)]
    Install {
        #[command(flatten)]
        common: Common,
        /// Replace a file or a foreign link; and, together with `--dir`, link from an `ot` that is
        /// not inside an app bundle.
        #[arg(long)]
        force: bool,
    },
    /// Remove the links that point into an OpenThrottle app, from both default directories (or
    /// `--dir`). Anything else is left alone.
    #[command(after_help = EXIT_HELP)]
    Uninstall {
        #[command(flatten)]
        common: Common,
    },
    /// Show where each link is, what it points at, and whether an earlier PATH entry shadows it.
    Status {
        #[command(flatten)]
        common: Common,
        /// One JSON object instead of text.
        #[arg(long)]
        json: bool,
    },
}

/// Why a command did not do what was asked.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Failure {
    /// The directory is not writable: exit [`EXIT_NEEDS_ADMIN`].
    #[error("{} is not writable; rerun with administrator rights (exit code {EXIT_NEEDS_ADMIN})", .0.display())]
    NeedsAdmin(PathBuf),
    /// A refusal, with the reason.
    #[error("{0}")]
    Refused(String),
    #[error("{context}: {source}")]
    Io {
        context: String,
        source: std::io::Error,
    },
}

fn io_failure(path: &Path, what: &str, source: std::io::Error) -> Failure {
    if source.kind() == ErrorKind::PermissionDenied {
        Failure::NeedsAdmin(path.parent().unwrap_or(path).to_owned())
    } else {
        Failure::Io {
            context: format!("{what} {}", path.display()),
            source,
        }
    }
}

// ---- pure core -------------------------------------------------------------------------------

/// The file of the program `name`.
fn program_file(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The directories `install` chooses between, and `uninstall` and `status` look in.
pub(crate) fn candidate_dirs(home: &Path) -> [PathBuf; 2] {
    let system = if cfg!(windows) {
        // On every user's PATH, and theirs to write.
        home.join(r"AppData\Local\Microsoft\WindowsApps")
    } else {
        PathBuf::from("/usr/local/bin")
    };
    [home.join(".local").join("bin"), system]
}

/// The first of [`candidate_dirs`] when `path` contains it, else the second.
pub(crate) fn default_dir(path: &str, home: &Path) -> PathBuf {
    let [local, system] = candidate_dirs(home);
    if on_path(path, &local) { local } else { system }
}

fn path_entries(path: &str) -> impl Iterator<Item = &str> {
    let separator = if cfg!(windows) { ';' } else { ':' };
    path.split(separator).filter(|entry| !entry.is_empty())
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (ot_platform::files::canonicalize(a), ot_platform::files::canonicalize(b)),
            (Ok(a), Ok(b)) if a == b
        )
}

/// Whether `path` lies in `<name>.app/Contents/MacOS/`; on Windows, in an `OpenThrottle` folder of
/// programs, where the installer puts them.
pub(crate) fn in_bundle(path: &Path) -> bool {
    if cfg!(windows) {
        return path.parent().and_then(Path::file_name) == Some(OsStr::new("OpenThrottle"));
    }
    path.ancestors().skip(1).any(|dir| {
        let contents = dir.parent();
        dir.file_name() == Some(OsStr::new("MacOS"))
            && contents.is_some_and(|c| c.file_name() == Some(OsStr::new("Contents")))
            && contents
                .and_then(Path::parent)
                .is_some_and(|app| app.extension() == Some(OsStr::new("app")))
    })
}

/// What a name in a target directory is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LinkState {
    /// Nothing there.
    Missing,
    /// A link to this bundle's binary.
    Linked,
    /// A link into an OpenThrottle app, but not this one (an older or moved copy, or one that was
    /// trashed): safe to replace or remove.
    Stale,
    /// A link that does not lead into an OpenThrottle app.
    Foreign,
    /// A regular file.
    File,
    /// A directory or something else.
    Other,
}

/// Where a symlink leads: the canonical target, or for a dangling one the literal target.
fn link_target(link: &Path) -> Option<PathBuf> {
    let literal = read_link(link).ok()?;
    let literal = if literal.is_absolute() {
        literal
    } else {
        link.parent().unwrap_or(Path::new("/")).join(literal)
    };
    Some(ot_platform::files::canonicalize(&literal).unwrap_or(literal))
}

/// Classify `link` against the binary it should point at.
pub(crate) fn link_state(link: &Path, expected: &Path) -> (LinkState, Option<PathBuf>) {
    let Ok(meta) = std::fs::symlink_metadata(link) else {
        return (LinkState::Missing, None);
    };
    if is_link(link) {
        let target = link_target(link);
        let state = match &target {
            Some(t) if same_path(t, expected) => LinkState::Linked,
            Some(t) if in_bundle(t) => LinkState::Stale,
            _ => LinkState::Foreign,
        };
        (state, target)
    } else if meta.is_file() {
        (LinkState::File, None)
    } else {
        (LinkState::Other, None)
    }
}

/// The first `name` on `path` before `dir`, if it is a different program from `expected`.
/// `None` when `dir` comes first, or is not on `path` at all.
pub(crate) fn shadowed_by(path: &str, dir: &Path, name: &str, expected: &Path) -> Option<PathBuf> {
    for entry in path_entries(path) {
        let entry = Path::new(entry);
        if same_path(entry, dir) {
            return None;
        }
        let candidate = if cfg!(windows) {
            let Some(found) = ot_platform::program::find_in(entry, Path::new(name)) else {
                continue;
            };
            // One of our own links is a file that starts the program.
            link_target(&found).unwrap_or(found)
        } else {
            entry.join(name)
        };
        if candidate.is_file() && !same_path(&candidate, expected) {
            return Some(candidate);
        }
    }
    None
}

pub(crate) fn on_path(path: &str, dir: &Path) -> bool {
    path_entries(path).any(|entry| same_path(Path::new(entry), dir))
}

/// What `install` did to one link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Created,
    Replaced,
    Unchanged,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Installed {
    pub(crate) name: &'static str,
    pub(crate) link: PathBuf,
    pub(crate) change: Change,
    /// A different program earlier on PATH that wins over this link.
    pub(crate) shadowed_by: Option<PathBuf>,
}

#[derive(Debug)]
pub(crate) struct InstallReport {
    pub(crate) links: Vec<Installed>,
    pub(crate) dir_on_path: bool,
}

/// Link [`LINKED`] from `exe_dir` (the canonical directory of the running `ot`) into `dir`.
///
/// `dir_explicit` is whether `--dir` was given: running from outside a bundle is allowed only with
/// that and `force`. Every refusal is decided before the first link is written.
pub(crate) fn install(
    exe_dir: &Path,
    dir: &Path,
    dir_explicit: bool,
    force: bool,
    path: &str,
) -> Result<InstallReport, Failure> {
    if !in_bundle(&exe_dir.join("ot")) && !(dir_explicit && force) {
        return Err(Failure::Refused(format!(
            "ot is running from {}, not from inside an OpenThrottle.app bundle, so there is nothing stable to link to. Run the ot in the app, or pass --dir and --force to link this one anyway",
            exe_dir.display()
        )));
    }
    let mut plan = Vec::new();
    for name in LINKED {
        let source = exe_dir.join(program_file(name));
        if !source.is_file() {
            return Err(Failure::Refused(format!(
                "{} does not exist",
                source.display()
            )));
        }
        let link = dir.join(link_name(name));
        let (state, target) = link_state(&link, &source);
        let refusal = match state {
            LinkState::Missing | LinkState::Linked | LinkState::Stale => None,
            LinkState::Foreign | LinkState::File if force => None,
            LinkState::Foreign => Some(format!(
                "{} is a link to {}, which is not an OpenThrottle app; --force replaces it",
                link.display(),
                target.map_or_else(|| "?".to_owned(), |t| t.display().to_string())
            )),
            LinkState::File => Some(format!(
                "{} is a regular file, not a link; --force replaces it",
                link.display()
            )),
            LinkState::Other => Some(format!(
                "{} is a directory or special file and is never replaced",
                link.display()
            )),
        };
        if let Some(reason) = refusal {
            return Err(Failure::Refused(reason));
        }
        plan.push((name, source, link, state));
    }

    if !dir.is_dir() {
        std::fs::create_dir_all(dir).map_err(|e| io_failure(&dir.join("x"), "creating", e))?;
    }
    let mut links = Vec::new();
    for (name, source, link, state) in plan {
        let change = if state == LinkState::Linked {
            Change::Unchanged
        } else {
            if state != LinkState::Missing {
                std::fs::remove_file(&link).map_err(|e| io_failure(&link, "removing", e))?;
            }
            make_link(&source, &link).map_err(|e| io_failure(&link, "linking", e))?;
            if state == LinkState::Missing {
                Change::Created
            } else {
                Change::Replaced
            }
        };
        links.push(Installed {
            name,
            shadowed_by: shadowed_by(path, dir, name, &source),
            link,
            change,
        });
    }
    Ok(InstallReport {
        links,
        dir_on_path: on_path(path, dir),
    })
}

/// The [`LINKED`] names in `dirs` that are links into an OpenThrottle app: what `uninstall` removes.
pub(crate) fn removable_links(dirs: &[PathBuf]) -> Vec<PathBuf> {
    dirs.iter()
        .flat_map(|dir| LINKED.map(|name| dir.join(link_name(name))))
        .filter(|link| is_link(link) && link_target(link).is_some_and(|t| in_bundle(&t)))
        .collect()
}

/// Remove, from each of `dirs`, the [`LINKED`] names that are links into an OpenThrottle app.
/// Returns what was removed.
pub(crate) fn uninstall(dirs: &[PathBuf]) -> Result<Vec<PathBuf>, Failure> {
    let mut removed = Vec::new();
    for link in removable_links(dirs) {
        std::fs::remove_file(&link).map_err(|e| io_failure(&link, "removing", e))?;
        removed.push(link);
    }
    Ok(removed)
}

/// `ot cli status --json`. Field names are camelCase and stable: the app and `ot doctor` read it.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CliStatus {
    /// Whether this `ot` runs from inside an `*.app/Contents/MacOS/`.
    pub(crate) in_bundle: bool,
    /// The canonical directory of the running `ot`.
    pub(crate) bundle_dir: String,
    /// The directory `install` would use without `--dir`.
    pub(crate) default_dir: String,
    /// One entry per directory and name, directories in the order checked.
    pub(crate) links: Vec<LinkStatus>,
    /// Aliases and functions in the login shell that hide `ot` or `ot-mcp`, as the daemon found
    /// them. Empty also when the daemon is not running or its PATH is a fallback: unknown.
    #[serde(default)]
    pub(crate) shell_shadows: Vec<ShellShadowStatus>,
}

/// A shell alias or function that runs instead of `ot` or `ot-mcp`.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShellShadowStatus {
    /// `ot` or `ot-mcp`.
    pub(crate) name: String,
    /// `alias` or `function`.
    pub(crate) kind: ShadowKind,
    /// The rc file that defines it, when one of the usual ones does.
    pub(crate) file: Option<String>,
    /// What the app and `ot doctor` show: what it is, where to look, and the fix.
    pub(crate) message: String,
}

/// The usual rc files of `shell` (a path such as `/bin/zsh`), for "look in …".
fn rc_hint(shell: Option<&str>) -> &'static str {
    match shell.and_then(|shell| Path::new(shell).file_name()?.to_str()) {
        Some("zsh") => "~/.zshrc or ~/.zprofile",
        Some("bash") => "~/.bashrc or ~/.bash_profile",
        Some("fish") => "~/.config/fish/config.fish",
        _ => "your shell's rc files",
    }
}

/// The daemon's findings (`system.info` `path.shadowed`), with the wording for each.
pub(crate) fn shell_shadows(path: &PathInfo) -> Vec<ShellShadowStatus> {
    path.shadowed
        .iter()
        .map(|shadow| {
            let place = match &shadow.file {
                Some(file) => format!("defined in {file}"),
                None => format!("look in {}", rc_hint(path.shell.as_deref())),
            };
            ShellShadowStatus {
                name: shadow.name.clone(),
                kind: shadow.kind,
                file: shadow.file.clone(),
                message: format!(
                    "{name} is a shell {kind} ({place}), so Terminal runs it instead of OpenThrottle's {name}. Remove or rename it, then open a new shell; `command {name}` runs the real one meanwhile",
                    name = shadow.name,
                    kind = shadow.kind.as_str(),
                ),
            }
        })
        .collect()
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkStatus {
    /// `ot` or `ot-mcp`.
    pub(crate) name: String,
    pub(crate) dir: String,
    /// `dir` + `name`.
    pub(crate) path: String,
    /// `missing`, `linked` (to this bundle), `stale` (into another OpenThrottle app), `foreign`,
    /// `file` or `other`.
    pub(crate) state: LinkState,
    /// Where a link leads.
    pub(crate) target: Option<String>,
    /// Whether `dir` is on the PATH that was checked.
    pub(crate) dir_on_path: bool,
    /// A different program of that name earlier on PATH, which wins over this link.
    pub(crate) shadowed_by: Option<String>,
}

pub(crate) fn status(exe_dir: &Path, dirs: &[PathBuf], default: &Path, path: &str) -> CliStatus {
    let mut links = Vec::new();
    for dir in dirs {
        for name in LINKED {
            let link = dir.join(link_name(name));
            let source = exe_dir.join(program_file(name));
            let (state, target) = link_state(&link, &source);
            links.push(LinkStatus {
                name: name.to_owned(),
                dir: dir.display().to_string(),
                path: link.display().to_string(),
                state,
                target: target.map(|t| t.display().to_string()),
                dir_on_path: on_path(path, dir),
                shadowed_by: if state == LinkState::Missing {
                    None
                } else {
                    shadowed_by(path, dir, name, &source).map(|p| p.display().to_string())
                },
            });
        }
    }
    CliStatus {
        in_bundle: in_bundle(&exe_dir.join("ot")),
        bundle_dir: exe_dir.display().to_string(),
        default_dir: default.display().to_string(),
        links,
        shell_shadows: Vec::new(),
    }
}

// ---- the shell -------------------------------------------------------------------------------

/// What the daemon reports of its PATH; `None` when it is not reachable.
pub(crate) async fn daemon_path(at: &Where) -> Option<PathInfo> {
    let socket = at.socket().ok()?;
    probe(&socket).await.map(|info| info.path)
}

/// The PATH to reason about: the daemon's (what agents get), else this process's.
pub(crate) async fn effective_path(at: &Where) -> String {
    match daemon_path(at).await {
        Some(info) if !info.effective.is_empty() => info.effective,
        _ => std::env::var("PATH").unwrap_or_default(),
    }
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let home = crate::home()?;
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .context("locating the running ot")?;
    let exe_dir = exe
        .parent()
        .context("the running ot has no directory")?
        .to_owned();
    let (common, force, json) = match &action {
        Action::Install { common, force } => (common, *force, false),
        Action::Uninstall { common } => (common, false, false),
        Action::Status { common, json } => (common, false, *json),
    };
    let daemon = runtime.block_on(daemon_path(&common.at));
    let path = match &daemon {
        Some(info) if !info.effective.is_empty() => info.effective.clone(),
        _ => std::env::var("PATH").unwrap_or_default(),
    };
    let shadows = daemon.as_ref().map(shell_shadows).unwrap_or_default();
    let default = default_dir(&path, &home);
    let dirs = match &common.dir {
        Some(dir) => vec![dir.clone()],
        None => candidate_dirs(&home).to_vec(),
    };

    let result = match &action {
        Action::Install { common, .. } => {
            let dir = common.dir.clone().unwrap_or_else(|| default.clone());
            install(&exe_dir, &dir, common.dir.is_some(), force, &path)
                .map(|report| report_install(&report) + &report_shadows(&shadows))
        }
        Action::Uninstall { .. } => uninstall(&dirs).map(|removed| report_uninstall(&removed)),
        Action::Status { .. } => {
            let mut status = status(&exe_dir, &dirs, &default, &path);
            status.shell_shadows = shadows;
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                print!("{}", report_status(&status));
            }
            return Ok(());
        }
    };
    match result {
        Ok(text) => {
            print!("{text}");
            Ok(())
        }
        Err(failure @ Failure::NeedsAdmin(_)) => {
            eprintln!("ot cli: {failure}");
            std::process::exit(EXIT_NEEDS_ADMIN);
        }
        Err(other) => Err(other.into()),
    }
}

fn report_install(report: &InstallReport) -> String {
    let mut out = String::new();
    for l in &report.links {
        let verb = match l.change {
            Change::Created => "linked",
            Change::Replaced => "relinked",
            Change::Unchanged => "already linked",
        };
        let _ = writeln!(out, "{verb}: {}", l.link.display());
    }
    for l in &report.links {
        if let Some(other) = &l.shadowed_by {
            let _ = writeln!(
                out,
                "warning: {} is shadowed by {}, which comes earlier on PATH",
                l.link.display(),
                other.display()
            );
        }
    }
    if !report.dir_on_path
        && let Some(dir) = report.links.first().and_then(|l| l.link.parent())
    {
        let _ = writeln!(out, "warning: {} is not on PATH", dir.display());
    }
    out
}

fn report_shadows(shadows: &[ShellShadowStatus]) -> String {
    shadows
        .iter()
        .map(|shadow| format!("warning: {}\n", shadow.message))
        .collect()
}

fn report_uninstall(removed: &[PathBuf]) -> String {
    if removed.is_empty() {
        return "nothing to remove\n".to_owned();
    }
    removed
        .iter()
        .map(|p| format!("removed: {}\n", p.display()))
        .collect()
}

fn report_status(status: &CliStatus) -> String {
    let mut out = format!(
        "running from: {}{}\ndefault directory: {}\n",
        status.bundle_dir,
        if status.in_bundle {
            ""
        } else {
            " (not an app bundle)"
        },
        status.default_dir
    );
    for l in &status.links {
        let _ = write!(out, "{}: {:?}", l.path, l.state);
        if let Some(target) = &l.target {
            let _ = write!(out, " -> {target}");
        }
        if let Some(other) = &l.shadowed_by {
            let _ = write!(out, " (shadowed by {other})");
        }
        out.push('\n');
    }
    for shadow in &status.shell_shadows {
        let _ = writeln!(out, "{}: {}", shadow.name, shadow.message);
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use super::*;

    struct Fixture {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        macos: PathBuf,
        home: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = ot_platform::files::canonicalize(tmp.path()).expect("canonical");
        let macos = root.join("OpenThrottle.app/Contents/MacOS");
        let home = root.join("home");
        std::fs::create_dir_all(&macos).expect("macos");
        std::fs::create_dir_all(home.join(".local/bin")).expect("home");
        for name in ["ot", "ot-mcp", "otd"] {
            std::fs::write(macos.join(name), "").expect("binary");
        }
        Fixture {
            _tmp: tmp,
            root,
            macos,
            home,
        }
    }

    fn path_of(dirs: &[&Path]) -> String {
        dirs.iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(":")
    }

    #[test]
    fn the_default_directory_is_local_bin_only_when_path_has_it() {
        let f = fixture();
        let local = f.home.join(".local/bin");
        assert_eq!(
            default_dir(&path_of(&[Path::new("/usr/bin"), &local]), &f.home),
            local
        );
        assert_eq!(
            default_dir("/usr/bin:/bin", &f.home),
            PathBuf::from("/usr/local/bin")
        );
        assert_eq!(default_dir("", &f.home), PathBuf::from("/usr/local/bin"));
    }

    #[test]
    fn install_links_ot_and_ot_mcp_but_never_otd_and_is_idempotent() {
        let f = fixture();
        let dir = f.home.join(".local/bin");
        let path = path_of(&[&dir]);
        let first = install(&f.macos, &dir, false, false, &path).expect("install");
        assert!(first.links.iter().all(|l| l.change == Change::Created));
        assert!(first.dir_on_path);
        assert_eq!(
            std::fs::read_link(dir.join("ot")).expect("link"),
            f.macos.join("ot")
        );
        assert!(dir.join("ot-mcp").is_symlink());
        assert!(!dir.join("otd").exists());

        let again = install(&f.macos, &dir, false, false, &path).expect("reinstall");
        assert!(again.links.iter().all(|l| l.change == Change::Unchanged));
    }

    #[test]
    fn a_link_into_another_openthrottle_app_is_replaced() {
        let f = fixture();
        let dir = f.home.join(".local/bin");
        let old = f.root.join("Old/OpenThrottle.app/Contents/MacOS");
        std::fs::create_dir_all(&old).expect("old");
        std::fs::write(old.join("ot"), "").expect("old ot");
        symlink(old.join("ot"), dir.join("ot")).expect("symlink");
        // A dangling one (a trashed app) is replaceable too.
        symlink(old.join("gone"), dir.join("ot-mcp")).expect("dangling");
        let report = install(&f.macos, &dir, false, false, "").expect("install");
        assert!(report.links.iter().all(|l| l.change == Change::Replaced));
        assert_eq!(
            std::fs::read_link(dir.join("ot")).expect("link"),
            f.macos.join("ot")
        );
    }

    #[test]
    fn install_refuses_files_foreign_links_and_non_bundles_unless_forced() {
        let f = fixture();
        let dir = f.home.join(".local/bin");
        std::fs::write(dir.join("ot"), "mine").expect("file");
        let err = install(&f.macos, &dir, false, false, "").expect_err("file");
        assert!(
            matches!(err, Failure::Refused(ref m) if m.contains("regular file")),
            "{err}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("ot")).expect("kept"),
            "mine"
        );

        std::fs::remove_file(dir.join("ot")).expect("rm");
        let elsewhere = f.root.join("cargo-ot");
        std::fs::write(&elsewhere, "").expect("elsewhere");
        symlink(&elsewhere, dir.join("ot")).expect("symlink");
        let err = install(&f.macos, &dir, false, false, "").expect_err("foreign");
        assert!(
            matches!(err, Failure::Refused(ref m) if m.contains("not an OpenThrottle app")),
            "{err}"
        );
        assert!(
            !dir.join("ot-mcp").exists(),
            "a refusal writes no link at all"
        );
        install(&f.macos, &dir, false, true, "").expect("forced");
        assert_eq!(
            std::fs::read_link(dir.join("ot")).expect("link"),
            f.macos.join("ot")
        );

        // Not from a bundle: refused, unless both --dir and --force.
        let loose = f.root.join("target/debug");
        std::fs::create_dir_all(&loose).expect("loose");
        for name in LINKED {
            std::fs::write(loose.join(name), "").expect("bin");
        }
        let other = f.root.join("other");
        let err = install(&loose, &other, true, false, "").expect_err("not bundle");
        assert!(
            matches!(err, Failure::Refused(ref m) if m.contains("not from inside")),
            "{err}"
        );
        let err = install(&loose, &other, false, true, "").expect_err("force alone");
        assert!(matches!(err, Failure::Refused(_)));
        assert!(!other.exists(), "a refusal creates nothing");
        install(&loose, &other, true, true, "").expect("dir and force");
        assert!(other.join("ot").is_symlink());
    }

    #[test]
    fn an_unwritable_directory_is_the_needs_admin_case() {
        let f = fixture();
        let dir = f.root.join("locked");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).expect("chmod");
        // A directory that is missing under one that cannot be written is the same case.
        let missing = install(&f.macos, &dir.join("sub/bin"), false, false, "");
        let existing = install(&f.macos, &dir, false, false, "");
        let writable_anyway = std::fs::write(dir.join("probe"), "").is_ok();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        if writable_anyway {
            // Running as root: permissions do not apply, so there is nothing to observe.
            return;
        }
        assert!(
            matches!(existing, Err(Failure::NeedsAdmin(_))),
            "{existing:?}"
        );
        assert!(
            matches!(missing, Err(Failure::NeedsAdmin(_))),
            "{missing:?}"
        );
        assert_eq!(EXIT_NEEDS_ADMIN, 77);
    }

    #[test]
    fn an_earlier_path_entry_with_the_same_name_shadows_the_link() {
        let f = fixture();
        let cargo = f.root.join("cargo/bin");
        std::fs::create_dir_all(&cargo).expect("cargo");
        std::fs::write(cargo.join("ot"), "").expect("cargo ot");
        let dir = f.home.join(".local/bin");
        let path = path_of(&[&cargo, &dir]);
        let report = install(&f.macos, &dir, false, false, &path).expect("install");
        let ot = report.links.iter().find(|l| l.name == "ot").expect("ot");
        assert_eq!(ot.shadowed_by, Some(cargo.join("ot")));
        let mcp = report
            .links
            .iter()
            .find(|l| l.name == "ot-mcp")
            .expect("mcp");
        assert_eq!(mcp.shadowed_by, None);
        assert!(report_install(&report).contains("shadowed by"));

        // Our directory first: no shadow. A link to the same binary is not a shadow either.
        let first = path_of(&[&dir, &cargo]);
        assert_eq!(shadowed_by(&first, &dir, "ot", &f.macos.join("ot")), None);
        std::fs::remove_file(cargo.join("ot")).expect("rm");
        symlink(f.macos.join("ot"), cargo.join("ot")).expect("same");
        assert_eq!(shadowed_by(&path, &dir, "ot", &f.macos.join("ot")), None);
    }

    #[test]
    fn status_reports_each_link_and_its_json_shape() {
        let f = fixture();
        let dir = f.home.join(".local/bin");
        let other = f.root.join("usr-local-bin");
        std::fs::create_dir_all(&other).expect("other");
        install(&f.macos, &dir, false, false, "").expect("install");
        std::fs::write(other.join("ot"), "x").expect("file");
        let path = path_of(&[&dir]);
        let s = status(&f.macos, &[dir.clone(), other.clone()], &dir, &path);
        assert!(s.in_bundle);
        assert_eq!(s.links.len(), 4);
        assert_eq!(s.links[0].state, LinkState::Linked);
        assert_eq!(
            s.links[0].target.as_deref(),
            Some(f.macos.join("ot").to_str().expect("utf8"))
        );
        assert!(s.links[0].dir_on_path && !s.links[2].dir_on_path);
        assert_eq!(s.links[2].state, LinkState::File);
        assert_eq!(s.links[3].state, LinkState::Missing);
        let json = serde_json::to_value(&s).expect("json");
        assert_eq!(json["inBundle"], true);
        assert_eq!(json["links"][0]["state"], "linked");
        assert_eq!(json["links"][3]["shadowedBy"], serde_json::Value::Null);
        assert!(json["links"][0]["dirOnPath"].is_boolean());
    }

    #[test]
    fn shell_shadows_reach_the_json_status_and_the_text_report() {
        let f = fixture();
        let dir = f.home.join(".local/bin");
        let mut s = status(&f.macos, std::slice::from_ref(&dir), &dir, "");
        assert!(s.shell_shadows.is_empty());
        s.shell_shadows = shell_shadows(&PathInfo {
            shell: Some("/bin/zsh".to_owned()),
            shadowed: vec![ot_client::ShellShadow {
                name: "ot".to_owned(),
                kind: ShadowKind::Alias,
                file: Some("/home/me/.zshrc".to_owned()),
            }],
            ..PathInfo::default()
        });
        let json = serde_json::to_value(&s).expect("json");
        let shadow = &json["shellShadows"][0];
        assert_eq!(shadow["name"], "ot");
        assert_eq!(shadow["kind"], "alias");
        assert_eq!(shadow["file"], "/home/me/.zshrc");
        assert!(
            shadow["message"]
                .as_str()
                .is_some_and(|m| m.contains("shell alias (defined in /home/me/.zshrc)"))
        );
        assert!(report_status(&s).contains("ot: ot is a shell alias"));
        assert!(report_shadows(&s.shell_shadows).starts_with("warning: ot is a shell alias"));
    }

    #[test]
    fn uninstall_removes_only_links_into_a_bundle_from_every_directory() {
        let f = fixture();
        let a = f.home.join(".local/bin");
        let b = f.root.join("usr-local-bin");
        std::fs::create_dir_all(&b).expect("b");
        install(&f.macos, &a, false, false, "").expect("a");
        install(&f.macos, &b, false, false, "").expect("b");
        // In `b`, `ot` becomes a foreign link and `ot-mcp` a file: both stay.
        std::fs::remove_file(b.join("ot")).expect("rm");
        let elsewhere = f.root.join("elsewhere");
        std::fs::write(&elsewhere, "").expect("elsewhere");
        symlink(&elsewhere, b.join("ot")).expect("foreign");
        std::fs::remove_file(b.join("ot-mcp")).expect("rm");
        std::fs::write(b.join("ot-mcp"), "file").expect("file");

        let removed = uninstall(&[a.clone(), b.clone()]).expect("uninstall");
        assert_eq!(removed, vec![a.join("ot"), a.join("ot-mcp")]);
        assert!(b.join("ot").is_symlink() && b.join("ot-mcp").is_file());
        assert!(f.macos.join("ot").exists(), "the target is untouched");
        assert!(uninstall(&[a]).expect("again").is_empty());
    }
}
