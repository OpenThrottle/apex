//! How `otd` is pacing its background work now (`power.get`, plan 01a2d21b): the profile, what the
//! host says about its power, and whether optional work is waiting.

use serde::{Deserialize, Serialize};

use crate::domain::PowerProfile;

/// The power state of the machine `otd` runs on. A reading that is `None` is unknown, which every
/// platform but macOS answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerStatus {
    /// `power.profile`, as a [`PowerProfile::as_str`] name.
    pub profile: String,
    /// Whether this machine's power can be read and held at all (macOS only).
    pub supported: bool,
    #[serde(default)]
    pub on_battery: Option<bool>,
    #[serde(default)]
    pub low_power: Option<bool>,
    #[serde(default)]
    pub locked: Option<bool>,
    /// Whether optional background work is waiting because of the above.
    pub paused: bool,
    /// [`crate::KeepAwakeSetting::during_turns`], so one read fills the settings section.
    pub during_turns: bool,
}

impl PowerStatus {
    /// The profile, [`PowerProfile::Balanced`] for a name this build does not know.
    #[must_use]
    pub fn profile(&self) -> PowerProfile {
        PowerProfile::parse(&self.profile).unwrap_or_default()
    }
}
