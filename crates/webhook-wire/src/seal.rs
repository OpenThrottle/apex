//! A sealed box: what the relay writes a request into, so that only `otd` can read it.
//!
//! The sender (the relay) makes a fresh X25519 key, derives a key from the Diffie-Hellman secret
//! with HKDF-SHA256 (the salt is both public keys) and encrypts with ChaCha20-Poly1305. The output is
//! the ephemeral public key then the ciphertext. Each box has its own key, so its nonce is fixed.
//! Without the recipient's secret key nothing can be recovered, and the sender itself cannot open it
//! once it has dropped the ephemeral secret.

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

const INFO: &[u8] = b"openthrottle-webhook-seal-v1";
/// The overhead of a box: the ephemeral key and the authentication tag.
pub const OVERHEAD: usize = 32 + 16;

/// The public key for a secret one: what `otd` registers.
#[must_use]
pub fn public_key(secret: &[u8; 32]) -> [u8; 32] {
    PublicKey::from(&StaticSecret::from(*secret)).to_bytes()
}

fn cipher(
    own: &StaticSecret,
    theirs: &PublicKey,
    ephemeral: &[u8; 32],
    recipient: &[u8; 32],
) -> Option<ChaCha20Poly1305> {
    let shared = own.diffie_hellman(theirs);
    // A low-order point makes every secret the same: refuse it.
    if !shared.was_contributory() {
        return None;
    }
    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(ephemeral);
    salt[32..].copy_from_slice(recipient);
    let mut key = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes())
        .expand(INFO, &mut key)
        .ok()?;
    Some(ChaCha20Poly1305::new(&Key::from(key)))
}

/// Seal `plaintext` to `recipient`. `ephemeral` is 32 fresh random bytes, used once.
#[must_use]
pub fn seal(recipient: &[u8; 32], ephemeral: [u8; 32], plaintext: &[u8]) -> Option<Vec<u8>> {
    let secret = StaticSecret::from(ephemeral);
    let public = PublicKey::from(&secret);
    let cipher = cipher(
        &secret,
        &PublicKey::from(*recipient),
        &public.to_bytes(),
        recipient,
    )?;
    let sealed = cipher.encrypt(&Nonce::default(), plaintext).ok()?;
    let mut out = public.to_bytes().to_vec();
    out.extend_from_slice(&sealed);
    Some(out)
}

/// Open a box with the recipient's secret key, or `None` when it is not theirs or was altered.
#[must_use]
pub fn open(secret: &[u8; 32], sealed: &[u8]) -> Option<Vec<u8>> {
    if sealed.len() < OVERHEAD {
        return None;
    }
    let (ephemeral, ciphertext) = sealed.split_at(32);
    let ephemeral: [u8; 32] = ephemeral.try_into().ok()?;
    let secret = StaticSecret::from(*secret);
    let public = PublicKey::from(&secret);
    let cipher = cipher(
        &secret,
        &PublicKey::from(ephemeral),
        &ephemeral,
        &public.to_bytes(),
    )?;
    cipher.decrypt(&Nonce::default(), ciphertext).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_recipient_opens_a_box() {
        let secret = [3u8; 32];
        let recipient = public_key(&secret);
        let sealed = seal(&recipient, [9u8; 32], b"hello hook").expect("sealed");
        assert_eq!(sealed.len(), b"hello hook".len() + OVERHEAD);
        assert!(!sealed.windows(5).any(|w| w == b"hello"));
        assert_eq!(open(&secret, &sealed).as_deref(), Some(&b"hello hook"[..]));
        assert_eq!(open(&[4u8; 32], &sealed), None);
        let mut altered = sealed.clone();
        *altered.last_mut().expect("bytes") ^= 1;
        assert_eq!(open(&secret, &altered), None);
        assert_eq!(open(&secret, &sealed[..10]), None);
    }
}
