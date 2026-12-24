//! The signed-request scheme: how the relay knows a request is from the account's `otd`.
//!
//! `otd` signs `openthrottle-webhook-relay-v1`, the method, the path with its query, the timestamp in
//! milliseconds and the SHA-256 of the body, separated by newlines, with the account's Ed25519 key,
//! and sends the key, the timestamp and the signature as headers. The account is the hash of the key
//! ([`ot_relay_wire::account_id`]). Whether the timestamp is recent is the caller's check.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use ot_relay_wire::{from_hex, to_hex};
use sha2::{Digest, Sha256};

pub const KEY_HEADER: &str = "x-ot-key";
pub const TIMESTAMP_HEADER: &str = "x-ot-timestamp";
pub const SIGNATURE_HEADER: &str = "x-ot-signature";

/// The three headers of a signed request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedHeaders {
    /// The Ed25519 public key, hex.
    pub key: String,
    /// Milliseconds since the epoch, as the signer's clock had it.
    pub timestamp: u64,
    /// The signature, hex.
    pub signature: String,
}

impl SignedHeaders {
    /// The headers as name and value pairs.
    #[must_use]
    pub fn pairs(&self) -> [(&'static str, String); 3] {
        [
            (KEY_HEADER, self.key.clone()),
            (TIMESTAMP_HEADER, self.timestamp.to_string()),
            (SIGNATURE_HEADER, self.signature.clone()),
        ]
    }
}

/// What is signed.
#[must_use]
pub fn signing_message(method: &str, target: &str, timestamp: u64, body: &[u8]) -> Vec<u8> {
    format!(
        "openthrottle-webhook-relay-v1\n{}\n{target}\n{timestamp}\n{}",
        method.to_ascii_uppercase(),
        to_hex(&Sha256::digest(body))
    )
    .into_bytes()
}

/// The public key for a signing seed: what the account is made from.
#[must_use]
pub fn public_key(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

/// Sign a request as `otd` does. `target` is the path and query, as sent.
#[must_use]
pub fn sign_request(
    seed: &[u8; 32],
    method: &str,
    target: &str,
    timestamp: u64,
    body: &[u8],
) -> SignedHeaders {
    let key = SigningKey::from_bytes(seed);
    let signature = key.sign(&signing_message(method, target, timestamp, body));
    SignedHeaders {
        key: to_hex(&key.verifying_key().to_bytes()),
        timestamp,
        signature: to_hex(&signature.to_bytes()),
    }
}

/// The key that signed the request, when the signature is valid for it. Not whether it is recent.
#[must_use]
pub fn verify_request(
    headers: &SignedHeaders,
    method: &str,
    target: &str,
    body: &[u8],
) -> Option<[u8; 32]> {
    let key: [u8; 32] = from_hex(&headers.key)?.try_into().ok()?;
    let signature = Signature::from_slice(&from_hex(&headers.signature)?).ok()?;
    VerifyingKey::from_bytes(&key)
        .ok()?
        .verify(
            &signing_message(method, target, headers.timestamp, body),
            &signature,
        )
        .ok()?;
    Some(key)
}
