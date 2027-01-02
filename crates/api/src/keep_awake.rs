//! "Keep this Mac awake" (plan 01a2cdeb): whether `otd` keeps the Mac awake and its display on for
//! as long as it runs, so the Mac does not lock through inactivity either.
//!
//! The setting is saved in the data folder and off by default. It is apart from
//! [`crate::WakeSetting`], and from the holds `otd` always takes during automation runs and loops.
//!
//! [`KeepAwakeSetting::during_turns`] is a second switch, on by default: while a chat turn runs the
//! Mac does not idle sleep, though its display may sleep and lock.

use serde::{Deserialize, Serialize};

/// The keep-awake setting as the daemon has it now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeepAwakeSetting {
    /// Whether the user turned it on (off by default: it costs battery and leaves an unattended
    /// Mac unlocked).
    pub enabled: bool,
    /// Whether this machine can do it at all (macOS only).
    pub supported: bool,
    /// Whether the Mac is being kept awake for it right now.
    #[serde(default)]
    pub active: bool,
    /// Why it could not start although it is on; `otd` tries again within a minute.
    #[serde(default)]
    pub error: Option<String>,
    /// Whether the Mac is kept awake (no idle sleep) while a chat turn runs; on by default. A turn
    /// that has waited 30 minutes on the user does not count, and the Battery saver profile lets go
    /// on battery.
    #[serde(default)]
    pub during_turns: bool,
}

/// What `keepAwake.set` changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeepAwakeSettingUpdate {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub during_turns: Option<bool>,
}
