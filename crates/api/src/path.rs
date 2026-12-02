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
    /// Whether `extra_path` entries were put in front of it at start.
    #[serde(default)]
    pub extra_path_applied: bool,
    /// The saved `extra_path`. It applies when the daemon next starts, so after a change this can
    /// differ from what `effective` was built from.
    #[serde(default)]
    pub extra_path: Vec<String>,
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

/// An `extra_path` entry: an absolute directory with no `:` or line break in it.
///
/// # Errors
///
/// Returns why the text is not one.
pub fn check_extra_path(text: &str) -> Result<(), String> {
    if text.is_empty() || !text.starts_with('/') {
        return Err(format!("{text:?} is not an absolute directory path"));
    }
    if text.contains([':', '\n', '\r', '\0']) {
        return Err(format!("{text:?} must not contain ':' or a line break"));
    }
    Ok(())
}
