//! The PATH the daemon and every agent it starts run with (plan 9120e913).
//!
//! A launchd agent starts with a bare PATH, so the bundled `otd` is started with `--resolve-path`
//! and asks the user's login shell for theirs. `system.info` reports the outcome, and `path.get` /
//! `path.set` read and change `extra_path`, the user's own additions (`ot path`).

use serde::{Deserialize, Serialize};

/// The PATH the bundled launch agent plist sets, and the last fallback when the login shell cannot
/// be asked and no earlier answer was saved.
///
/// `xtask/src/package.rs` (`launch_agent_plist`) writes the same string: xtask does not depend on
/// this crate, so a test in `ot-service` keeps the two equal.
pub const STATIC_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// Where agent CLIs install themselves when no package manager is involved, searched even when the
/// PATH does not name them and added after every PATH the daemon runs with. A leading `~/` is the
/// user's home folder ([`well_known_dirs`]).
pub const WELL_KNOWN_DIRS: &[&str] = if cfg!(windows) {
    &[
        "~/.local/bin",
        "~/.opencode/bin",
        "~/.bun/bin",
        "~/.cargo/bin",
        "~/AppData/Roaming/npm",
        "~/AppData/Local/pnpm",
        "~/AppData/Local/Volta/bin",
        "~/AppData/Local/cursor-agent",
        "~/AppData/Local/Microsoft/WinGet/Links",
        "~/scoop/shims",
    ]
} else {
    &[
        "~/.local/bin",
        "~/.opencode/bin",
        "~/.bun/bin",
        "~/.npm-global/bin",
        "~/.cargo/bin",
        "~/.volta/bin",
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ]
};

/// [`WELL_KNOWN_DIRS`] with `~/` expanded from `home`; the home-relative entries are left out when
/// there is no (absolute) home.
#[must_use]
pub fn well_known_dirs(home: Option<&std::path::Path>) -> Vec<std::path::PathBuf> {
    let home = home.filter(|home| home.is_absolute());
    WELL_KNOWN_DIRS
        .iter()
        .filter_map(|dir| match dir.strip_prefix("~/") {
            // A part at a time, for the system's own separator.
            Some(rest) => home.map(|home| {
                rest.split('/')
                    .fold(home.to_owned(), |dir, part| dir.join(part))
            }),
            None => Some(std::path::PathBuf::from(dir)),
        })
        .collect()
}

/// Where the daemon's PATH came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathSource {
    /// `otd` was not started with `--resolve-path`: it kept the PATH it inherited.
    #[default]
    Inherited,
    /// The user's login shell answered.
    LoginShell,
    /// The shell could not be asked; the last PATH it answered with was used.
    LastGood,
    /// The user's PATH as Windows keeps it for the programs they start. There is no login shell.
    System,
    /// Neither worked; the static PATH of the launch agent plist.
    Static,
}

impl PathSource {
    /// The name `ot path show` and the logs use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inherited => "inherited",
            Self::LoginShell => "login_shell",
            Self::LastGood => "last_good",
            Self::System => "system",
            Self::Static => "static",
        }
    }
}

/// The PATH the daemon runs with, and the saved `extra_path`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathInfo {
    /// The PATH of the daemon process, which every agent it starts inherits.
    pub effective: String,
    /// Where `effective` came from (apart from `extra_path`).
    pub source: PathSource,
    /// Whether `extra_path` entries are in front of it.
    #[serde(default)]
    pub extra_path_applied: bool,
    /// The saved `extra_path`, in front of the rest of `effective`. A change applies at once.
    #[serde(default)]
    pub extra_path: Vec<String>,
    /// The login shell that was asked for its PATH; `None` when there was none to ask.
    #[serde(default)]
    pub shell: Option<String>,
    /// How long the shell lookup took, in milliseconds; `None` when no shell was asked.
    #[serde(default)]
    pub shell_ms: Option<u64>,
    /// Why the shell gave no PATH, when it did not.
    #[serde(default)]
    pub shell_failure: Option<ShellFailure>,
    /// The same, as the daemon logged it (`/bin/zsh did not answer within 10s`).
    #[serde(default)]
    pub shell_error: Option<String>,
    /// Whether the daemon is still asking the shell in the background; a better PATH is adopted
    /// without a restart when it answers.
    #[serde(default)]
    pub retry_pending: bool,
    /// Names the login shell defines as an alias or function: `ot` or `ot-mcp` typed in Terminal
    /// runs that instead of the program on PATH. Only a `login_shell` answer carries it; empty
    /// also means "unknown" (the shell did not say, or was not asked).
    #[serde(default)]
    pub shadowed: Vec<ShellShadow>,
}

/// What kind of shell definition hides a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShadowKind {
    Alias,
    Function,
}

impl ShadowKind {
    /// The word the CLI and the app use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Alias => "alias",
            Self::Function => "function",
        }
    }
}

/// A shell alias or function that hides `ot` or `ot-mcp`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellShadow {
    /// `ot` or `ot-mcp`.
    pub name: String,
    pub kind: ShadowKind,
    /// The rc file that most likely defines it, when one of the usual ones does.
    #[serde(default)]
    pub file: Option<String>,
}

/// Why the login shell gave no PATH.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellFailure {
    /// It did not answer in time (heavy rc files).
    TimedOut,
    /// It exited non-zero, with and without `-i`.
    Failed,
    /// It exited without printing a PATH.
    NoPath,
    /// `SHELL` is unset and the passwd entry names no shell.
    NoShell,
    /// Not zsh, bash or fish.
    Unsupported,
    /// It could not be started (missing, not executable).
    Spawn,
}

/// What `path.set` changes: directories to add to, and to remove from, `extra_path`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathUpdate {
    #[serde(default)]
    pub add: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
}

/// An `extra_path` entry: an absolute directory with no line break in it, nor what separates the
/// entries of a PATH (`:`, on Windows `;`). The daemon's own system says which.
///
/// # Errors
///
/// Returns why the text is not one.
pub fn check_extra_path(text: &str) -> Result<(), String> {
    if !std::path::Path::new(text).is_absolute() {
        return Err(format!("{text:?} is not an absolute directory path"));
    }
    let separator = if cfg!(windows) { ';' } else { ':' };
    if text.contains([separator, '\n', '\r', '\0']) {
        return Err(format!(
            "{text:?} must not contain '{separator}' or a line break"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    #[cfg(windows)]
    #[test]
    fn well_known_dirs_are_in_the_home() {
        let dirs = well_known_dirs(Some(Path::new(r"C:\Users\me")));
        assert!(dirs.contains(&PathBuf::from(r"C:\Users\me\AppData\Roaming\npm")));
        assert_eq!(
            dirs[0].to_str(),
            Some(r"C:\Users\me\.local\bin"),
            "with the system's own separators"
        );
        assert!(well_known_dirs(None).is_empty());
        assert_eq!(check_extra_path(r"C:\tools"), Ok(()));
        assert!(check_extra_path("/tools").is_err() && check_extra_path(r"C:\a;C:\b").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn well_known_dirs_expand_home_and_skip_it_when_missing() {
        let dirs = well_known_dirs(Some(Path::new("/Users/me")));
        assert_eq!(dirs.len(), WELL_KNOWN_DIRS.len());
        assert!(dirs.contains(&PathBuf::from("/Users/me/.local/bin")));
        assert!(dirs.contains(&PathBuf::from("/Users/me/.opencode/bin")));
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));

        for home in [None, Some(Path::new("relative"))] {
            let dirs = well_known_dirs(home);
            assert!(dirs.iter().all(|dir| dir.is_absolute()), "{dirs:?}");
            assert!(dirs.contains(&PathBuf::from("/usr/local/bin")));
            assert!(!dirs.iter().any(|dir| dir.ends_with(".local/bin")));
        }
    }
}
