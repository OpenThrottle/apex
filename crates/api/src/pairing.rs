//! Phone pairing types and the QR payload (ADR-10, ADR-15).
//!
//! The desktop shows a QR code carrying a [`PairingPayload`]: a one-time secret, the SHA-256
//! fingerprint of the daemon's self-signed certificate, and the addresses to reach it. The phone
//! connects to one of them pinned to that fingerprint, sends the secret to `pairing.complete` and
//! gets a per-device token back.

use ot_domain::{Device, UnixMillis};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The WebSocket path of the one unauthenticated TCP exchange, `pairing.complete`. Every other path
/// needs `Authorization: Bearer <device token>`.
pub const PAIR_PATH: &str = "/pair";

/// The WebSocket path on which a client of the Unix socket says it works for an agent (`ot-mcp`).
/// The daemon then answers as the daemon's agent caller: schedules an agent made are marked and
/// held for approval, and it cannot approve anything. Every other path is a person's client. The
/// socket's file mode is still the only authentication; this narrows what the MCP can send.
pub const AGENT_PATH: &str = "/agent";

/// The scheme every payload starts with.
const SCHEME: &str = "ot-pair://";
/// A pairing secret is 32 random bytes, in hex.
const SECRET_HEX_LEN: usize = 64;
/// A SHA-256 fingerprint is 32 bytes, in hex.
const FINGERPRINT_HEX_LEN: usize = 64;

/// Why a payload could not be read.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum PayloadError {
    #[error("not a pairing code (it should start with {SCHEME})")]
    Scheme,
    #[error("the pairing code is malformed: {0}")]
    Malformed(&'static str),
}

/// What the QR code carries.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingPayload {
    /// The one-time secret, 64 lower-case hex characters.
    pub secret: String,
    /// The SHA-256 of the daemon's certificate (DER), 64 lower-case hex characters.
    pub fingerprint: String,
    /// `host:port` addresses to try, in order.
    pub addresses: Vec<String>,
}

// The secret is a credential until it is used or expires: keep it out of logs.
impl std::fmt::Debug for PairingPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingPayload")
            .field("secret", &"<redacted>")
            .field("fingerprint", &self.fingerprint)
            .field("addresses", &self.addresses)
            .finish()
    }
}

impl PairingPayload {
    /// `ot-pair://<secret>/<fingerprint>?addr=<host:port>&addr=...`
    #[must_use]
    pub fn encode(&self) -> String {
        let mut text = format!("{SCHEME}{}/{}", self.secret, self.fingerprint);
        for (n, address) in self.addresses.iter().enumerate() {
            text.push(if n == 0 { '?' } else { '&' });
            text.push_str("addr=");
            text.push_str(address);
        }
        text
    }

    /// Read a payload; surrounding whitespace is ignored (a pasted code often has some).
    pub fn parse(text: &str) -> Result<Self, PayloadError> {
        let rest = text
            .trim()
            .strip_prefix(SCHEME)
            .ok_or(PayloadError::Scheme)?;
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (secret, fingerprint) = path
            .split_once('/')
            .ok_or(PayloadError::Malformed("no fingerprint"))?;
        let secret = secret.to_ascii_lowercase();
        if secret.len() != SECRET_HEX_LEN || !is_hex(&secret) {
            return Err(PayloadError::Malformed("the secret is not 64 hex digits"));
        }
        let fingerprint = normalize_fingerprint(fingerprint).ok_or(PayloadError::Malformed(
            "the fingerprint is not 64 hex digits",
        ))?;
        let mut addresses = Vec::new();
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let address = pair
                .strip_prefix("addr=")
                .ok_or(PayloadError::Malformed("unknown field"))?;
            if !is_valid_address(address) {
                return Err(PayloadError::Malformed("an address is not host:port"));
            }
            addresses.push(address.to_owned());
        }
        if addresses.is_empty() {
            return Err(PayloadError::Malformed("no address to connect to"));
        }
        Ok(Self {
            secret,
            fingerprint,
            addresses,
        })
    }
}

/// `host:port`, `[v6]:port`: only characters that can appear in one, with a numeric port.
pub(crate) fn is_valid_address(address: &str) -> bool {
    let Some((host, port)) = address.rsplit_once(':') else {
        return false;
    };
    !host.is_empty()
        && port.parse::<u16>().is_ok()
        && address
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '_' | '[' | ']'))
}

fn is_hex(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Lower-case hex of `bytes`.
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// The SHA-256 fingerprint of a DER certificate, as 64 lower-case hex characters.
#[must_use]
pub fn fingerprint_of(certificate_der: &[u8]) -> String {
    to_hex(&Sha256::digest(certificate_der))
}

/// A fingerprint as 64 lower-case hex characters, from hex that may be upper case or
/// colon-separated (`AB:CD:..`, how tools print them). `None` if it is not a SHA-256.
#[must_use]
pub fn normalize_fingerprint(text: &str) -> Option<String> {
    let hex: String = text
        .trim()
        .chars()
        .filter(|c| *c != ':')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    (hex.len() == FINGERPRINT_HEX_LEN && is_hex(&hex)).then_some(hex)
}

/// What `pairing.begin` returns: the code to show, and when it stops working.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingInvite {
    /// The text to render as a QR code, or to paste on the phone.
    pub payload: String,
    pub expires_at: UnixMillis,
    /// The certificate fingerprint inside the payload, for showing next to it.
    pub fingerprint: String,
    /// The addresses inside the payload.
    pub addresses: Vec<String>,
}

impl std::fmt::Debug for PairingInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingInvite")
            .field("payload", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("fingerprint", &self.fingerprint)
            .field("addresses", &self.addresses)
            .finish()
    }
}

/// What `pairing.complete` returns. The token is shown once: the daemon keeps only its hash.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedDevice {
    pub device: Device,
    /// The bearer token for every later connection: `Authorization: Bearer <token>`.
    pub token: String,
}

impl std::fmt::Debug for PairedDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairedDevice")
            .field("device", &self.device)
            .field("token", &"<redacted>")
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload() -> PairingPayload {
        PairingPayload {
            secret: "ab".repeat(32),
            fingerprint: "cd".repeat(32),
            addresses: vec!["192.168.1.5:7420".to_owned(), "[fd7a::1]:7420".to_owned()],
        }
    }

    #[test]
    fn a_payload_round_trips() {
        let text = payload().encode();
        assert!(text.starts_with("ot-pair://abab"));
        assert_eq!(PairingPayload::parse(&format!("  {text}\n")), Ok(payload()));
    }

    #[test]
    fn junk_is_refused() {
        let good = payload().encode();
        for bad in [
            "https://example.com",
            "ot-pair://short/short?addr=a:1",
            &good
                .replace("addr=192.168.1.5:7420&", "")
                .replace("?addr=", "?x="),
            &format!("ot-pair://{}/{}", "ab".repeat(32), "cd".repeat(32)),
            &good.replace("7420", "99999"),
        ] {
            assert!(PairingPayload::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn fingerprints_normalize() {
        let fp = fingerprint_of(b"cert");
        let colons = fp
            .as_bytes()
            .chunks(2)
            .map(|pair| String::from_utf8_lossy(pair).to_ascii_uppercase())
            .collect::<Vec<_>>()
            .join(":");
        assert_eq!(normalize_fingerprint(&colons), Some(fp));
        assert_eq!(normalize_fingerprint("abc"), None);
    }

    #[test]
    fn debug_never_prints_a_secret() {
        let shown = format!("{:?}", payload());
        assert!(!shown.contains("abab"));
    }
}
