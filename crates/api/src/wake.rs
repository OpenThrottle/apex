//! "Wake this Mac for automation runs" (plan 9be2c046): whether `otd` registers a wake shortly
//! before the earliest automation fires, and what it has registered.
//!
//! The setting is saved in the data folder. Registering a wake needs administrator rights on
//! macOS, so [`WakeSetting::error`] says when that failed; holding the Mac awake during a run does
//! not and is always on.

use serde::{Deserialize, Serialize};

use crate::domain::UnixMillis;

/// The wake setting as the daemon has it now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeSetting {
    /// Whether the user turned it on (off by default: a wake costs battery).
    pub enabled: bool,
    /// Whether this machine can do it at all (macOS only).
    pub supported: bool,
    /// The wake registered right now: a minute before the earliest enabled, approved fire.
    #[serde(default)]
    pub next_wake_at: Option<UnixMillis>,
    /// Why no wake could be registered although it is on: it needs administrator rights, say.
    #[serde(default)]
    pub error: Option<String>,
}

/// What `wake.set` changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeSettingUpdate {
    #[serde(default)]
    pub enabled: Option<bool>,
}
