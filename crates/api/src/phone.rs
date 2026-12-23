//! Phone access: whether the daemon serves phones over TCP+TLS, and where (ADR-10, ADR-15).
//!
//! The setting is saved in the data folder and read by `otd` at start; `phoneAccess.set` changes it
//! while the daemon runs, starting or stopping only the TCP listener. Only a local client may
//! change it.

use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

use crate::endpoints::{Endpoint, TailscaleStatus};
use crate::pairing::is_valid_address;

/// The address phone access binds when none was chosen: every interface, port 7420.
pub const DEFAULT_PHONE_BIND: &str = "0.0.0.0:7420";

/// Phone access as the daemon has it now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneAccess {
    /// Whether phone access is on: the saved setting, or on when `--tcp` / `OTD_TCP` forced it.
    pub enabled: bool,
    /// The address to listen on (`host:port`), as saved.
    pub bind: String,
    /// The `host:port` addresses to put in the pairing QR code; empty means the bind address (or,
    /// for `0.0.0.0`, this machine's LAN address).
    pub advertise: Vec<String>,
    /// The address actually listening right now; `None` when the listener is off.
    #[serde(default)]
    pub listening: Option<String>,
    /// The addresses a new pairing code carries, while listening.
    #[serde(default)]
    pub addresses: Vec<String>,
    /// The same addresses with the kind of route each is, best first (plan 01a2a1cb, R7).
    #[serde(default)]
    pub endpoints: Vec<Endpoint>,
    /// Tailscale on the daemon's machine, as of this call: not installed, logged out, stopped or up
    /// (R6). `None` while phone access is off, since nothing was looked up.
    #[serde(default)]
    pub tailscale: Option<TailscaleStatus>,
    /// The certificate fingerprint phones pin, while listening.
    #[serde(default)]
    pub fingerprint: Option<String>,
    /// Set when the command line or the environment (`--tcp`, `OTD_TCP`) decided this run: the
    /// setting cannot be changed until the daemon restarts without it.
    #[serde(default)]
    pub fixed_by: Option<String>,
    /// Why the listener is not up although it is enabled (the port is taken, say).
    #[serde(default)]
    pub error: Option<String>,
}

impl Default for PhoneAccess {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: DEFAULT_PHONE_BIND.to_owned(),
            advertise: Vec::new(),
            listening: None,
            addresses: Vec::new(),
            endpoints: Vec::new(),
            tailscale: None,
            fingerprint: None,
            fixed_by: None,
            error: None,
        }
    }
}

/// What `phoneAccess.set` changes; a field left out stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneAccessUpdate {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub bind: Option<String>,
    #[serde(default)]
    pub advertise: Option<Vec<String>>,
}

/// A bind address: `ip:port`, `[v6]:port`.
pub fn parse_bind(text: &str) -> Result<SocketAddr, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("{text:?} is not an address like 0.0.0.0:7420"))
}

/// An advertised address: `host:port` with a numeric port.
pub fn check_advertise(text: &str) -> Result<(), String> {
    if is_valid_address(text) {
        Ok(())
    } else {
        Err(format!("{text:?} is not a host:port address"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked() {
        assert!(parse_bind("0.0.0.0:7420").is_ok());
        assert!(parse_bind("[::1]:7420").is_ok());
        assert!(parse_bind("my-mac.local:7420").is_err());
        assert!(check_advertise("my-mac.tailnet.ts.net:7420").is_ok());
        assert!(check_advertise("nope").is_err());
    }

    #[test]
    fn the_default_is_off_on_the_default_bind() {
        let off = PhoneAccess::default();
        assert!(!off.enabled && off.bind == DEFAULT_PHONE_BIND);
    }
}
