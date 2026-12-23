//! Linked machines: other daemons this one is a paired device of (OT plan 01a2a1cb, R11).
//!
//! The linking daemon is a device on the other machine, with the scopes the other side gave it.
//! Its token is kept by the daemon (the Keychain on a Mac); a client that has to connect to the
//! machine (`ot-mcp`, the app) asks for it with `machines.credentials`.

use ot_domain::{DeviceScopes, UnixMillis};
use serde::{Deserialize, Serialize};

use crate::EndpointKind;

/// One linked machine, as `machines.list` shows it. Holds no secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedMachine {
    /// The machine's name here: a plain file-safe name, which `delegate_chat` and `?machine=` use.
    pub name: String,
    /// `host:port` addresses to try, best route first.
    pub addresses: Vec<String>,
    /// The kind of route the first address is.
    pub route: EndpointKind,
    /// What the other side lets this daemon do; unknown for a machine linked by hand.
    pub scopes: Option<DeviceScopes>,
    pub linked_at: UnixMillis,
    /// The last time a client took this machine's credentials to connect to it.
    pub last_seen_at: Option<UnixMillis>,
}

/// What a client needs to connect to a linked machine. The token is a credential: it is redacted
/// in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineCredentials {
    pub name: String,
    pub token: String,
    pub fingerprint: String,
    pub addresses: Vec<String>,
}

impl std::fmt::Debug for MachineCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MachineCredentials")
            .field("name", &self.name)
            .field("addresses", &self.addresses)
            .finish_non_exhaustive()
    }
}

/// Where a request to be linked stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum LinkState {
    /// Waiting for someone on the other machine to approve the code.
    Waiting,
    /// Approved: the machine is in the list.
    Linked { machine: String },
    /// Turned down, expired, unreachable or refused: why, in a sentence.
    Failed { message: String },
}

/// A link made by code, as `machines.pending` shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingLink {
    pub id: String,
    /// The `host:port` asked.
    pub address: String,
    /// The code to read out on the other machine, `ABCD-EFGH`.
    pub code: String,
    /// The start of the certificate the other machine showed, to compare with its approval card.
    pub fingerprint: String,
    pub expires_at: UnixMillis,
    pub state: LinkState,
}

/// A machine linked to the one a device is paired with, offered to that device (plan 01a2a1cb,
/// R3). Accepting asks the machine for a device token of the device's own scopes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineOffer {
    /// The machine's name on the daemon the device is paired with.
    pub name: String,
    /// Its routes, best first.
    pub addresses: Vec<String>,
}

/// A device token for one linked machine, handed to the device by the daemon it is paired with.
/// The token is a credential: it is redacted in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineGrant {
    pub name: String,
    pub fingerprint: String,
    pub addresses: Vec<String>,
    /// The device's token on that machine, with the scopes of its token here.
    pub token: String,
    pub device_id: ot_domain::DeviceId,
    pub scopes: DeviceScopes,
}

impl std::fmt::Debug for MachineGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MachineGrant")
            .field("name", &self.name)
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

/// How accepting one offer went.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum OfferResult {
    /// The machine minted a token.
    Granted { grant: MachineGrant },
    /// It did not (offline, refused, no such machine); the offer stays open.
    Failed { name: String, message: String },
}

/// The longest a machine's name may be.
pub const MAX_MACHINE_NAME: usize = 40;

/// `name` as a machine name: letters, digits, `.`, `_` and `-` (the name of a file, as
/// `delegate_chat` takes it), trimmed.
///
/// # Errors
/// Why it cannot be one.
pub fn clean_machine_name(name: &str) -> Result<String, &'static str> {
    let name = name.trim();
    let plain = !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !plain {
        Err("a machine name uses letters, digits, dots, dashes and underscores only")
    } else if name.chars().count() > MAX_MACHINE_NAME {
        Err("a machine name is at most 40 characters")
    } else {
        Ok(name.to_owned())
    }
}

/// A machine name made from any text (a device's name, a host): the unsupported characters become
/// dashes. Empty text gives `machine`.
#[must_use]
pub fn machine_name_from(text: &str) -> String {
    let mapped: String = text
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = mapped.trim_matches(|c| c == '-' || c == '.');
    if trimmed.is_empty() {
        "machine".to_owned()
    } else {
        trimmed.chars().take(MAX_MACHINE_NAME).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_file_safe() {
        assert_eq!(clean_machine_name(" studio "), Ok("studio".to_owned()));
        assert!(clean_machine_name("a/b").is_err());
        assert!(clean_machine_name("..").is_err());
        assert_eq!(machine_name_from("Matt's Mac Studio"), "Matt-s-Mac-Studio");
        assert_eq!(machine_name_from("  "), "machine");
    }
}

/// A chat a parent delegated to a linked machine (plan 01a2a1cb, R11). It lives on that machine's
/// daemon; this is the parent's record of it, so the link survives a restart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteChild {
    pub parent_chat_id: ot_domain::ChatId,
    /// The linked machine's name.
    pub machine: String,
    /// The child's id on that machine.
    pub chat_id: ot_domain::ChatId,
    /// Its title when it was started.
    pub title: String,
    pub created_at: UnixMillis,
}

/// What `ot pair --local-token` prints on a host (plan 01a2a1cb, R9): a device token made there
/// for a caller that is already that user (it got in over SSH), and where to reach the daemon on
/// the host's own loopback. The token is a credential: `PairedDevice` redacts it in `Debug`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalToken {
    pub paired: crate::PairedDevice,
    /// The certificate fingerprint to pin.
    pub fingerprint: String,
    /// The TCP port the daemon listens on, reachable on the host's `127.0.0.1`.
    pub port: u16,
}

/// One check of `machines.testSsh`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshStep {
    /// What was checked, in a few words: "Sign-in", "Platform", "OpenThrottle".
    pub stage: String,
    pub ok: bool,
    pub detail: String,
}

/// What `machines.testSsh` found out about a host without changing anything on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshTest {
    /// The host as written back: `user@host:port`.
    pub target: String,
    /// Every stage passed: adding the host will work.
    pub ok: bool,
    /// The host needs a sign-in in a terminal first (`machines.sshLogin`).
    pub needs_login: bool,
    pub steps: Vec<SshStep>,
}
