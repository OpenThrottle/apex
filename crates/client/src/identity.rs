//! The `ts.net` route's second check (plan 01a2a1cb, R6): after a handshake with a certificate
//! from a public authority, the daemon must prove it holds the pinned identity too.
//!
//! The client sends a fresh nonce to `/identity` on the same connection. The daemon answers with
//! its pinned certificate and a signature over the nonce made with that certificate's key. The
//! certificate must hash to the paired fingerprint and the signature must verify under its key.

use ot_api::{IdentityProof, MAX_NONCE_BYTES, from_hex, identity_message, to_hex};
use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The longest answer read: a certificate and a signature, hex encoded, with headers.
const MAX_RESPONSE: usize = 16 * 1024;

/// A fresh random nonce.
pub(crate) fn new_nonce() -> Result<Vec<u8>, String> {
    let mut nonce = [0u8; MAX_NONCE_BYTES];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut nonce)
        .map_err(|_| "no random numbers for the identity check".to_owned())?;
    Ok(nonce.to_vec())
}

/// Ask the daemon on `stream` to prove it holds the identity pinned as `pin`.
pub(crate) async fn check<S>(stream: &mut S, pin: &[u8; 32]) -> Result<(), String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let nonce = new_nonce()?;
    let request = format!(
        "GET {}?nonce={} HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n",
        ot_api::IDENTITY_PATH,
        to_hex(&nonce)
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|err| format!("asking the daemon to prove its identity: {err}"))?;
    let body = read_response(stream).await?;
    let proof: IdentityProof = serde_json::from_slice(&body)
        .map_err(|err| format!("the daemon's identity answer was unreadable: {err}"))?;
    verify(pin, &nonce, &proof)
}

/// Read one HTTP response and return its body: headers up to the blank line, then
/// `Content-Length` bytes. Nothing else is on the connection yet, so nothing is over-read.
async fn read_response<S>(stream: &mut S) -> Result<Vec<u8>, String>
where
    S: tokio::io::AsyncRead + Unpin,
{
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    let head_end = loop {
        if let Some(at) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        if buffer.len() > MAX_RESPONSE {
            return Err("the daemon's identity answer was too long".to_owned());
        }
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|err| format!("reading the daemon's identity answer: {err}"))?;
        if n == 0 {
            return Err(
                "the daemon closed the connection instead of proving its identity".to_owned(),
            );
        }
        buffer.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).to_ascii_lowercase();
    let status_ok = head
        .lines()
        .next()
        .is_some_and(|line| line.split_whitespace().nth(1) == Some("200"));
    if !status_ok {
        return Err("the daemon does not offer to prove its identity".to_owned());
    }
    let length: usize = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse().ok())
        .ok_or_else(|| "the daemon's identity answer has no length".to_owned())?;
    if length > MAX_RESPONSE {
        return Err("the daemon's identity answer was too long".to_owned());
    }
    while buffer.len() < head_end + length {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|err| format!("reading the daemon's identity answer: {err}"))?;
        if n == 0 {
            return Err("the daemon's identity answer was cut short".to_owned());
        }
        buffer.extend_from_slice(&chunk[..n]);
    }
    Ok(buffer[head_end..head_end + length].to_vec())
}

/// Check a proof: the certificate hashes to `pin`, and the signature over `nonce` is made by its
/// key.
///
/// # Errors
/// Why the proof does not hold.
pub fn verify(pin: &[u8; 32], nonce: &[u8], proof: &IdentityProof) -> Result<(), String> {
    let certificate =
        from_hex(&proof.certificate).ok_or("the identity proof's certificate is not hex")?;
    let signature =
        from_hex(&proof.signature).ok_or("the identity proof's signature is not hex")?;
    if !bool::from(Sha256::digest(&certificate)[..].ct_eq(pin)) {
        return Err(format!(
            "the daemon's identity {}",
            crate::trace::FINGERPRINT_MISMATCH
        ));
    }
    let key =
        subject_public_key(&certificate).ok_or("the pinned certificate has no readable key")?;
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, key)
        .verify(&identity_message(nonce), &signature)
        .map_err(|_| "the daemon could not prove it holds the pinned key".to_owned())
}

/// One DER element: its tag, content and what follows it.
fn element(der: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = der.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 || rest.len() < count {
            return None;
        }
        let length = rest[..count]
            .iter()
            .fold(0usize, |acc, byte| (acc << 8) | usize::from(*byte));
        (length, &rest[count..])
    };
    (rest.len() >= length).then(|| (tag, &rest[..length], &rest[length..]))
}

/// The subject public key bits of an X.509 certificate.
fn subject_public_key(certificate: &[u8]) -> Option<&[u8]> {
    let (_, certificate, _) = element(certificate)?;
    let (_, mut tbs, _) = element(certificate)?;
    // [0] version is optional; then serial, signature, issuer, validity and subject.
    let (tag, _, after) = element(tbs)?;
    if tag == 0xa0 {
        tbs = after;
    }
    for _ in 0..5 {
        tbs = element(tbs)?.2;
    }
    let (_, spki, _) = element(tbs)?;
    let (_, _, bits) = element(spki)?;
    let (tag, bits, _) = element(bits)?;
    // A BIT STRING: a count of unused bits (0), then the key.
    (tag == 0x03 && bits.first() == Some(&0)).then(|| &bits[1..])
}
