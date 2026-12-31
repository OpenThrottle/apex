//! Checking a delivery's signature (W8). HMAC-SHA256 is always required.
//!
//! `generic`: `X-OT-Signature: sha256=<hex>` over `<timestamp>.<body>`, the unix-seconds timestamp in
//! `X-OT-Timestamp`, so the timestamp is part of what is signed and cannot be swapped. `github`:
//! `X-Hub-Signature-256: sha256=<hex>` over the body; it carries no timestamp, so replays are
//! stopped by the `X-GitHub-Delivery` dedupe, not here.

use ot_domain::WebhookPreset;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::render::header_value;

pub const GENERIC_SIGNATURE_HEADER: &str = "x-ot-signature";
pub const GENERIC_TIMESTAMP_HEADER: &str = "x-ot-timestamp";
pub const GITHUB_SIGNATURE_HEADER: &str = "x-hub-signature-256";

/// Why a delivery was refused: each maps to a delivery outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyError {
    /// No signature, a malformed one, or one that does not match (also a missing timestamp).
    BadSignature,
    /// Signed correctly, but its timestamp is further from now than the tolerance, in the past or
    /// the future.
    StaleTimestamp,
}

const BLOCK: usize = 64;

/// HMAC-SHA256 (RFC 2104).
#[must_use]
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0_u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|b| b ^ 0x36));
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(block.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

/// The `sha256=<hex>` a `generic` sender puts in its signature header.
#[must_use]
pub fn sign_generic(secret: &[u8], timestamp: i64, body: &[u8]) -> String {
    let mut message = format!("{timestamp}.").into_bytes();
    message.extend_from_slice(body);
    format!("sha256={}", hex(&hmac_sha256(secret, &message)))
}

/// What tells one signed `generic` request from another: a digest of exactly what was signed, so a
/// replay matches however its signature is spelled. `None` without a timestamp header.
#[must_use]
pub fn signed_digest(headers: &[(String, String)], body: &[u8]) -> Option<String> {
    let raw = header_value(headers, GENERIC_TIMESTAMP_HEADER)?;
    let mut digest = Sha256::new();
    digest.update(raw.trim().as_bytes());
    digest.update(b".");
    digest.update(body);
    Some(format!("signed:{}", hex(&digest.finalize())))
}

/// Checks a delivery. `now_secs` is the time in unix seconds, `tolerance_secs` the window either
/// side of it. The signature is compared first, so an unsigned or forged request never learns
/// whether its timestamp would have passed.
///
/// # Errors
/// [`VerifyError::BadSignature`] or [`VerifyError::StaleTimestamp`].
pub fn verify(
    preset: WebhookPreset,
    secret: &[u8],
    headers: &[(String, String)],
    body: &[u8],
    now_secs: i64,
    tolerance_secs: u32,
) -> Result<(), VerifyError> {
    match preset {
        WebhookPreset::Github => {
            let given = signature_bytes(headers, GITHUB_SIGNATURE_HEADER)?;
            let expected = hmac_sha256(secret, body);
            check(&given, &expected)
        }
        WebhookPreset::Generic => {
            let given = signature_bytes(headers, GENERIC_SIGNATURE_HEADER)?;
            let raw =
                header_value(headers, GENERIC_TIMESTAMP_HEADER).ok_or(VerifyError::BadSignature)?;
            let timestamp: i64 = raw.trim().parse().map_err(|_| VerifyError::BadSignature)?;
            let expected = {
                let mut message = format!("{}.", raw.trim()).into_bytes();
                message.extend_from_slice(body);
                hmac_sha256(secret, &message)
            };
            check(&given, &expected)?;
            if now_secs.abs_diff(timestamp) > u64::from(tolerance_secs) {
                return Err(VerifyError::StaleTimestamp);
            }
            Ok(())
        }
    }
}

fn check(given: &[u8], expected: &[u8; 32]) -> Result<(), VerifyError> {
    // `ct_eq` on slices of different lengths is false without comparing contents.
    if bool::from(given.ct_eq(expected.as_slice())) {
        Ok(())
    } else {
        Err(VerifyError::BadSignature)
    }
}

fn signature_bytes(headers: &[(String, String)], name: &str) -> Result<Vec<u8>, VerifyError> {
    let value = header_value(headers, name).ok_or(VerifyError::BadSignature)?;
    let digits = value
        .trim()
        .strip_prefix("sha256=")
        .ok_or(VerifyError::BadSignature)?;
    unhex(digits).ok_or(VerifyError::BadSignature)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn generic(secret: &[u8], ts: i64, body: &[u8]) -> Vec<(String, String)> {
        vec![
            ("X-OT-Timestamp".to_owned(), ts.to_string()),
            ("X-OT-Signature".to_owned(), sign_generic(secret, ts, body)),
        ]
    }

    #[test]
    fn hmac_matches_the_rfc_4231_vectors() {
        assert_eq!(
            hex(&hmac_sha256(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // A key longer than the block is hashed first (test case 6).
        assert_eq!(
            hex(&hmac_sha256(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn a_valid_generic_signature_passes() {
        let headers = generic(b"s3cret", NOW, b"{\"a\":1}");
        assert_eq!(
            verify(
                WebhookPreset::Generic,
                b"s3cret",
                &headers,
                b"{\"a\":1}",
                NOW,
                300
            ),
            Ok(())
        );
    }

    #[test]
    fn a_wrong_secret_body_or_signature_is_bad() {
        let headers = generic(b"s3cret", NOW, b"body");
        for (secret, body) in [(&b"other"[..], &b"body"[..]), (b"s3cret", b"body!")] {
            assert_eq!(
                verify(WebhookPreset::Generic, secret, &headers, body, NOW, 300),
                Err(VerifyError::BadSignature)
            );
        }
        let truncated = h(&[
            ("x-ot-timestamp", &NOW.to_string()),
            ("x-ot-signature", "sha256=abcd"),
        ]);
        for bad in [
            truncated,
            h(&[("x-ot-timestamp", &NOW.to_string())]),
            vec![],
        ] {
            assert_eq!(
                verify(WebhookPreset::Generic, b"s3cret", &bad, b"body", NOW, 300),
                Err(VerifyError::BadSignature)
            );
        }
        let not_hex = h(&[("x-ot-timestamp", "1"), ("x-ot-signature", "sha256=zz")]);
        assert_eq!(
            verify(WebhookPreset::Generic, b"k", &not_hex, b"", NOW, 300),
            Err(VerifyError::BadSignature)
        );
        let no_prefix = h(&[("x-ot-timestamp", "1"), ("x-ot-signature", "abcd")]);
        assert_eq!(
            verify(WebhookPreset::Generic, b"k", &no_prefix, b"", NOW, 300),
            Err(VerifyError::BadSignature)
        );
    }

    #[test]
    fn the_timestamp_is_inside_what_is_signed() {
        // A captured signature carried with a fresher timestamp fails the signature, not the window.
        let old = NOW - 10_000;
        let mut headers = generic(b"k", old, b"x");
        headers[0].1 = NOW.to_string();
        assert_eq!(
            verify(WebhookPreset::Generic, b"k", &headers, b"x", NOW, 300),
            Err(VerifyError::BadSignature)
        );
    }

    #[test]
    fn a_stale_or_future_timestamp_is_refused_at_the_window_edge() {
        for ts in [NOW - 300, NOW + 300] {
            let headers = generic(b"k", ts, b"x");
            assert_eq!(
                verify(WebhookPreset::Generic, b"k", &headers, b"x", NOW, 300),
                Ok(())
            );
        }
        for ts in [NOW - 301, NOW + 301, NOW - 86_400] {
            let headers = generic(b"k", ts, b"x");
            assert_eq!(
                verify(WebhookPreset::Generic, b"k", &headers, b"x", NOW, 300),
                Err(VerifyError::StaleTimestamp)
            );
        }
        // The automation's own tolerance applies.
        let headers = generic(b"k", NOW - 600, b"x");
        assert_eq!(
            verify(WebhookPreset::Generic, b"k", &headers, b"x", NOW, 900),
            Ok(())
        );
    }

    #[test]
    fn a_non_numeric_timestamp_is_a_bad_signature() {
        let headers = h(&[("x-ot-timestamp", "soon"), ("x-ot-signature", "sha256=00")]);
        assert_eq!(
            verify(WebhookPreset::Generic, b"k", &headers, b"x", NOW, 300),
            Err(VerifyError::BadSignature)
        );
    }

    #[test]
    fn github_signs_the_body_alone_and_has_no_window() {
        let body = b"{\"zen\":\"Keep it logically awesome.\"}";
        let sig = format!(
            "sha256={}",
            hex(&hmac_sha256(b"It's a Secret to Everybody", body))
        );
        let headers = h(&[("X-Hub-Signature-256", &sig)]);
        assert_eq!(
            verify(
                WebhookPreset::Github,
                b"It's a Secret to Everybody",
                &headers,
                body,
                0,
                300
            ),
            Ok(())
        );
        assert_eq!(
            verify(
                WebhookPreset::Github,
                b"It's a Secret to Everybody",
                &headers,
                body,
                i64::MAX,
                1
            ),
            Ok(())
        );
        assert_eq!(
            verify(WebhookPreset::Github, b"wrong", &headers, body, 0, 300),
            Err(VerifyError::BadSignature)
        );
        assert_eq!(
            verify(WebhookPreset::Github, b"k", &[], body, 0, 300),
            Err(VerifyError::BadSignature)
        );
    }

    #[test]
    fn a_generic_signature_does_not_pass_as_github() {
        let headers = generic(b"k", NOW, b"x");
        assert_eq!(
            verify(WebhookPreset::Github, b"k", &headers, b"x", NOW, 300),
            Err(VerifyError::BadSignature)
        );
    }
}
