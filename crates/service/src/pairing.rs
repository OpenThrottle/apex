//! Pairing secrets and device tokens (ADR-10).
//!
//! * A **pairing secret** is 32 random bytes shown once, in the QR code. It works once and only
//!   for [`Config::pairing_ttl`](crate::Config) (five minutes by default). The daemon keeps only
//!   its SHA-256, in memory: a restart forgets every outstanding secret.
//! * A **device token** is `<device id>.<64 hex digits>`: the id names the device, the secret half
//!   is 32 random bytes. The daemon keeps only the SHA-256 of the secret half, in the `devices`
//!   table, and compares in constant time. Because the id is part of the token, a token can only
//!   ever authenticate the one device it was issued to.
//! * Failed `pairing.complete` calls are counted; too many in a minute drops every outstanding
//!   secret and refuses new attempts until the minute is up.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ot_api::domain::UnixMillis;
use ot_api::{PairingInvite, PairingPayload, to_hex};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Outstanding secrets at once; starting another drops the oldest.
const MAX_INVITES: usize = 8;
/// Failed attempts allowed per [`FAILURE_WINDOW`].
const MAX_FAILURES: usize = 5;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);

/// 32 random bytes from the operating system.
pub(crate) fn random_bytes() -> Result<[u8; 32], getrandom::Error> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)?;
    Ok(bytes)
}

/// SHA-256 of `text`, as lower-case hex.
pub(crate) fn sha256_hex(text: &str) -> String {
    to_hex(&Sha256::digest(text.as_bytes()))
}

/// Whether two hex hashes are equal, in time that does not depend on where they differ.
pub(crate) fn hashes_equal(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

/// A new token for `id` (a device's, or an outside-agent client's), and the hash to store for it.
pub(crate) fn new_token(id: impl std::fmt::Display) -> Result<(String, String), getrandom::Error> {
    let secret = to_hex(&random_bytes()?);
    let hash = sha256_hex(&secret);
    Ok((format!("{id}.{secret}"), hash))
}

/// The id (a device's, or an outside-agent client's) and secret half of a presented token; `None`
/// if it is not shaped like one.
pub(crate) fn split_token<I: std::str::FromStr>(token: &str) -> Option<(I, &str)> {
    let (id, secret) = token.trim().split_once('.')?;
    let secret_ok = secret.len() == 64 && secret.bytes().all(|b| b.is_ascii_hexdigit());
    (secret_ok && id.len() == 36)
        .then(|| id.parse().ok())
        .flatten()
        .map(|id| (id, secret))
}

/// Why `pairing.complete` refused.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The secret is wrong, used, or expired. Deliberately not told apart.
    Invalid,
    /// Too many wrong attempts lately.
    TooManyAttempts,
    /// TCP is not on, so there is nothing to pair with.
    Unavailable,
}

/// Where a phone reaches the daemon, known once TCP+TLS is serving.
#[derive(Clone, Debug)]
pub(crate) struct Endpoint {
    pub fingerprint: String,
    pub addresses: Vec<String>,
    pub listen: String,
}

#[derive(Debug)]
struct Invite {
    hash: String,
    expires: Instant,
}

#[derive(Debug, Default)]
struct State {
    endpoint: Option<Endpoint>,
    invites: Vec<Invite>,
    failures: VecDeque<Instant>,
}

/// The outstanding pairing secrets.
#[derive(Debug)]
pub(crate) struct Pairing {
    ttl: Duration,
    state: Mutex<State>,
}

impl Pairing {
    pub(crate) fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            state: Mutex::new(State::default()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        // Nothing here can leave the state half-updated, so a poisoned lock is still good.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set_endpoint(&self, endpoint: Endpoint) {
        self.state().endpoint = Some(endpoint);
    }

    /// Phone access is off: there is nowhere to pair, and every outstanding secret is void.
    pub(crate) fn clear_endpoint(&self) {
        let mut state = self.state();
        state.endpoint = None;
        state.invites.clear();
    }

    pub(crate) fn endpoint(&self) -> Option<Endpoint> {
        self.state().endpoint.clone()
    }

    /// A new one-time secret, as the invite to show.
    pub(crate) fn begin(&self) -> Result<PairingInvite, Refusal> {
        let secret = to_hex(&random_bytes().map_err(|_| Refusal::Unavailable)?);
        let now = Instant::now();
        let mut state = self.state();
        let endpoint = state.endpoint.clone().ok_or(Refusal::Unavailable)?;
        state.invites.retain(|invite| invite.expires > now);
        if state.invites.len() >= MAX_INVITES {
            state.invites.remove(0);
        }
        state.invites.push(Invite {
            hash: sha256_hex(&secret),
            expires: now + self.ttl,
        });
        let payload = PairingPayload {
            secret,
            fingerprint: endpoint.fingerprint.clone(),
            addresses: endpoint.addresses.clone(),
        };
        let ttl_ms = i64::try_from(self.ttl.as_millis()).unwrap_or(i64::MAX);
        Ok(PairingInvite {
            payload: payload.encode(),
            expires_at: UnixMillis::now().plus_millis(ttl_ms),
            fingerprint: endpoint.fingerprint,
            addresses: endpoint.addresses,
        })
    }

    /// Spend `secret`: it matched an unexpired invite, which is gone now.
    pub(crate) fn complete(&self, secret: &str) -> Result<(), Refusal> {
        let now = Instant::now();
        let mut state = self.state();
        state.invites.retain(|invite| invite.expires > now);
        state
            .failures
            .retain(|at| now.duration_since(*at) < FAILURE_WINDOW);
        if state.failures.len() >= MAX_FAILURES {
            return Err(Refusal::TooManyAttempts);
        }
        let presented = sha256_hex(secret.trim().to_ascii_lowercase().as_str());
        // Compare against every invite, so how long this takes does not say which one matched.
        let mut found = None;
        for (n, invite) in state.invites.iter().enumerate() {
            if hashes_equal(&invite.hash, &presented) {
                found = Some(n);
            }
        }
        if let Some(n) = found {
            state.invites.remove(n);
            return Ok(());
        }
        state.failures.push_back(now);
        if state.failures.len() >= MAX_FAILURES {
            tracing::warn!("too many wrong pairing secrets; dropping every outstanding one");
            state.invites.clear();
        }
        Err(Refusal::Invalid)
    }

    /// How many unexpired secrets are outstanding.
    #[cfg(test)]
    fn outstanding(&self) -> usize {
        let now = Instant::now();
        self.state()
            .invites
            .iter()
            .filter(|invite| invite.expires > now)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairing(ttl: Duration) -> Pairing {
        let pairing = Pairing::new(ttl);
        pairing.set_endpoint(Endpoint {
            fingerprint: "ab".repeat(32),
            addresses: vec!["127.0.0.1:7420".to_owned()],
            listen: "127.0.0.1:7420".to_owned(),
        });
        pairing
    }

    fn secret_of(invite: &PairingInvite) -> Result<String, ot_api::PayloadError> {
        Ok(PairingPayload::parse(&invite.payload)?.secret)
    }

    #[test]
    fn a_secret_works_once() -> anyhow::Result<()> {
        let pairing = pairing(Duration::from_secs(60));
        let secret = secret_of(&pairing.begin().map_err(|r| anyhow::anyhow!("{r:?}"))?)?;
        assert_eq!(pairing.complete(&secret), Ok(()));
        assert_eq!(pairing.complete(&secret), Err(Refusal::Invalid));
        Ok(())
    }

    #[test]
    fn a_secret_expires() -> anyhow::Result<()> {
        let pairing = pairing(Duration::from_millis(20));
        let secret = secret_of(&pairing.begin().map_err(|r| anyhow::anyhow!("{r:?}"))?)?;
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(pairing.complete(&secret), Err(Refusal::Invalid));
        assert_eq!(pairing.outstanding(), 0);
        Ok(())
    }

    #[test]
    fn guessing_locks_pairing_out_and_drops_every_secret() -> anyhow::Result<()> {
        let pairing = pairing(Duration::from_secs(60));
        let secret = secret_of(&pairing.begin().map_err(|r| anyhow::anyhow!("{r:?}"))?)?;
        for _ in 0..MAX_FAILURES {
            assert_eq!(pairing.complete(&"00".repeat(32)), Err(Refusal::Invalid));
        }
        // Even the right secret is refused now, and it is gone.
        assert_eq!(pairing.complete(&secret), Err(Refusal::TooManyAttempts));
        assert_eq!(pairing.outstanding(), 0);
        Ok(())
    }

    #[test]
    fn begin_needs_an_endpoint() {
        let pairing = Pairing::new(Duration::from_secs(60));
        assert!(matches!(pairing.begin(), Err(Refusal::Unavailable)));
    }

    #[test]
    fn tokens_name_their_device_and_hash_their_secret() -> anyhow::Result<()> {
        let id = ot_api::domain::DeviceId::new_v7();
        let (token, hash) = new_token(id)?;
        let (parsed, secret) = split_token::<ot_api::domain::DeviceId>(&token)
            .ok_or_else(|| anyhow::anyhow!("no split"))?;
        assert_eq!(parsed, id);
        assert!(hashes_equal(&sha256_hex(secret), &hash));
        assert!(!hashes_equal(&sha256_hex("other"), &hash));
        assert!(split_token::<ot_api::domain::DeviceId>("nope").is_none());
        assert!(split_token::<ot_api::domain::DeviceId>(&format!("{id}.short")).is_none());
        Ok(())
    }
}
