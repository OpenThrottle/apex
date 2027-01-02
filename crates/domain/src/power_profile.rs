//! The values of `power.profile` (OT plan 01a2d21b): how much background work `otd` does.

/// How `otd` paces its background work. It never touches running turns, loops or automations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PowerProfile {
    /// The usual intervals, never pausing.
    Performance,
    /// The usual intervals; optional work pauses in Low Power Mode.
    #[default]
    Balanced,
    /// Longer intervals; optional work pauses on battery or while the screen is locked.
    BatterySaver,
}

impl PowerProfile {
    pub const ALL: [Self; 3] = [Self::Performance, Self::Balanced, Self::BatterySaver];

    /// The stored and wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Performance => "performance",
            Self::Balanced => "balanced",
            Self::BatterySaver => "batterySaver",
        }
    }

    /// The profile a name stands for.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == text)
    }
}
