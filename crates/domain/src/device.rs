//! Paired devices (ADR-10).

use serde::{Deserialize, Serialize};

use crate::{DeviceId, UnixMillis};

/// A phone that has paired with the daemon. The token it authenticates with is never part of this
/// type: the daemon keeps only a hash of it, and hands the token out once, when pairing completes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: DeviceId,
    /// What the user (or the phone) called it, e.g. "Matt's iPhone".
    pub name: String,
    pub created_at: UnixMillis,
    /// The last time the device authenticated; `None` if it never has since pairing.
    pub last_seen_at: Option<UnixMillis>,
    /// What the device may do (OT plan 01a2a1cb, R5). A device paired before scopes existed has all.
    #[serde(default)]
    pub scopes: DeviceScopes,
}

/// One kind of thing a device may do. `Read` is always held.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceScope {
    /// List and read everything.
    Read,
    /// Send messages, answer approvals and questions, start and stop runs, settle threads.
    Operate,
    /// Project actions and terminals.
    Terminal,
    /// Settings, automations and their approvals, pairing, devices, machines.
    Admin,
}

impl DeviceScope {
    /// Every scope, weakest first.
    pub const ALL: [Self; 4] = [Self::Read, Self::Operate, Self::Terminal, Self::Admin];

    const fn bit(self) -> u8 {
        1 << self as u8
    }

    /// The word stored and shown for it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Operate => "operate",
            Self::Terminal => "terminal",
            Self::Admin => "admin",
        }
    }
}

/// The scopes a device holds. `read` is always in it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct DeviceScopes(u8);

impl DeviceScopes {
    /// Everything: what a device paired before scopes existed has.
    pub const FULL: Self = Self(0b1111);

    /// The scopes in `scopes`, plus `read`.
    #[must_use]
    pub fn new(scopes: impl IntoIterator<Item = DeviceScope>) -> Self {
        Self(
            scopes
                .into_iter()
                .fold(DeviceScope::Read.bit(), |bits, scope| bits | scope.bit()),
        )
    }

    #[must_use]
    pub const fn contains(self, scope: DeviceScope) -> bool {
        self.0 & scope.bit() != 0
    }

    /// The held scopes, weakest first.
    pub fn iter(self) -> impl Iterator<Item = DeviceScope> {
        DeviceScope::ALL
            .into_iter()
            .filter(move |scope| self.contains(*scope))
    }

    /// The preset these scopes are exactly, if they are one.
    #[must_use]
    pub fn preset(self) -> Option<DevicePreset> {
        DevicePreset::ALL
            .into_iter()
            .find(|preset| preset.scopes() == self)
    }

    /// What to call these scopes: their preset's name, or `Custom (read, terminal)`.
    #[must_use]
    pub fn label(self) -> String {
        self.preset().map_or_else(
            || format!("Custom ({})", self.to_csv().replace(',', ", ")),
            |preset| preset.label().to_owned(),
        )
    }

    /// Comma-separated words, as stored: `read,operate`.
    #[must_use]
    pub fn to_csv(self) -> String {
        self.iter()
            .map(DeviceScope::as_str)
            .collect::<Vec<_>>()
            .join(",")
    }

    /// Read what [`to_csv`](Self::to_csv) wrote; `None` for a word that is no scope.
    #[must_use]
    pub fn from_csv(text: &str) -> Option<Self> {
        let mut scopes = Vec::new();
        for word in text
            .split(',')
            .map(str::trim)
            .filter(|word| !word.is_empty())
        {
            scopes.push(DeviceScope::ALL.into_iter().find(|s| s.as_str() == word)?);
        }
        Some(Self::new(scopes))
    }
}

impl Default for DeviceScopes {
    /// Full, as a device paired before scopes existed.
    fn default() -> Self {
        Self::FULL
    }
}

impl std::fmt::Debug for DeviceScopes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl Serialize for DeviceScopes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl<'de> Deserialize<'de> for DeviceScopes {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::new(Vec::<DeviceScope>::deserialize(deserializer)?))
    }
}

/// A named set of scopes, offered when pairing and in Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DevicePreset {
    /// `read`.
    ReadOnly,
    /// `read` and `operate`.
    Standard,
    /// All four.
    Full,
}

impl DevicePreset {
    pub const ALL: [Self; 3] = [Self::ReadOnly, Self::Standard, Self::Full];

    #[must_use]
    pub fn scopes(self) -> DeviceScopes {
        match self {
            Self::ReadOnly => DeviceScopes::new([]),
            Self::Standard => DeviceScopes::new([DeviceScope::Operate]),
            Self::Full => DeviceScopes::FULL,
        }
    }

    /// The name shown to the user.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read-only",
            Self::Standard => "Standard",
            Self::Full => "Full",
        }
    }

    /// What it lets a device do, in a line.
    #[must_use]
    pub const fn summary(self) -> &'static str {
        match self {
            Self::ReadOnly => "Can look at everything and change nothing",
            Self::Standard => "Can also send messages, answer approvals and start or stop runs",
            Self::Full => "Can also use terminals and change settings, automations and devices",
        }
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    #[test]
    fn presets_round_trip_and_read_is_always_held() {
        for preset in DevicePreset::ALL {
            assert_eq!(preset.scopes().preset(), Some(preset));
            assert!(preset.scopes().contains(DeviceScope::Read));
            let json = serde_json::to_string(&preset.scopes()).unwrap_or_default();
            assert_eq!(
                serde_json::from_str::<DeviceScopes>(&json).ok(),
                Some(preset.scopes())
            );
        }
        assert_eq!(DeviceScopes::new([]).to_csv(), "read");
        assert_eq!(
            DeviceScopes::from_csv("read,operate"),
            Some(DevicePreset::Standard.scopes())
        );
        assert_eq!(DeviceScopes::from_csv("read,fly"), None);
        assert_eq!(DeviceScopes::new([DeviceScope::Terminal]).preset(), None);
    }
}
