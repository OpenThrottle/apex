//! The identity proof of a `ts.net` route (plan 01a2a1cb, R6).
//!
//! On a Tailscale HTTPS route the daemon presents a certificate from a public authority, which
//! says only that the name is right. To show it is also the daemon the device paired with, a
//! client sends a nonce to [`IDENTITY_PATH`] after the handshake; the daemon answers with its
//! pinned certificate and a signature over [`message`] made with that certificate's key. The
//! client checks the certificate against the paired fingerprint and the signature against its key.

use serde::{Deserialize, Serialize};

/// The path of the proof, an anonymous GET: `/identity?nonce=<hex>`.
pub const IDENTITY_PATH: &str = "/identity";
/// The longest nonce, in bytes.
pub const MAX_NONCE_BYTES: usize = 32;

/// What a signature covers: a fixed label, then the client's nonce. The label keeps it from ever
/// being a TLS handshake signature.
#[must_use]
pub fn identity_message(nonce: &[u8]) -> Vec<u8> {
    let mut message = b"openthrottle identity v1\0".to_vec();
    message.extend_from_slice(nonce);
    message
}

/// The daemon's answer, both fields as lower-case hex.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityProof {
    /// The pinned certificate, DER.
    pub certificate: String,
    /// An ASN.1 ECDSA P-256 signature over [`identity_message`].
    pub signature: String,
}

/// Bytes from hex digits; `None` for odd length or a character that is not hex.
#[must_use]
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    text.as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        let bytes = [0u8, 15, 16, 255];
        assert_eq!(from_hex(&crate::to_hex(&bytes)), Some(bytes.to_vec()));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
    }
}
