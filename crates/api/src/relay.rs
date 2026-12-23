//! "Reach this Mac from anywhere" (plan 01a2a1cb, R2; it amends ADR-15): `otd` holds one outbound
//! WebSocket to a relay, which splices a paired client's pinned TLS session to it. Off by default.

use serde::{Deserialize, Serialize};

/// The relay setting and whether `otd` is connected to it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayAccess {
    /// Whether the setting is on.
    pub enabled: bool,
    /// The relay's base URL (`wss://…`), empty until the user sets it.
    pub url: String,
    /// This Mac's account on the relay: the hash of its relay key. Known once the key exists.
    #[serde(default)]
    pub account: Option<String>,
    /// `otd` is connected to the relay now.
    pub connected: bool,
    /// Why it is not connected (or could not start), in words.
    #[serde(default)]
    pub error: Option<String>,
    /// The address a client dials, once the relay is on: what a pairing code carries.
    #[serde(default)]
    pub address: Option<String>,
}

/// What `relay.set` changes; a field left out stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayUpdate {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub url: Option<String>,
}
