//! Pairing secrets and device tokens (ADR-10).
//!
//! * A **pairing secret** is 32 random bytes shown once, in the QR code. It works once and only
//!   for [`Config::pairing_ttl`](crate::Config) (five minutes by default). The daemon keeps only
//!   its SHA-256, in memory: a restart forgets every outstanding secret.
//! * A **device token** is `<device id>.<64 hex digits>`: the id names the device, the secret half
//!   is 32 random bytes. The daemon keeps only the SHA-256 of the secret half, in the `devices`
//!   table, and compares in constant time. Because the id is part of the token, a token can only
//!   ever authenticate the one device it was issued to.
//! * An **access request** (plan 01a2a1cb, R4) is the other way in: a new device sends its name
//!   and shows an 8-character Crockford base32 code; an admin (or the Mac) approves the request
//!   by the code and picks the scopes. The code is valid for ten minutes, at most 8 requests wait
//!   at once, and a wrong code at approval counts in the same failure window as a wrong pairing
//!   secret.
//! * Failed `pairing.complete` calls are counted; too many in a minute drops every outstanding
//!   secret and refuses new attempts until the minute is up.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ot_api::domain::{DeviceScopes, UnixMillis};
use ot_api::{
    AccessOutcome, AccessRequest, AccessTicket, Endpoint as ApiEndpoint, PairedDevice,
    PairingInvite, PairingPayload, to_hex,
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Outstanding secrets at once; starting another drops the oldest.
const MAX_INVITES: usize = 8;
/// Failed attempts allowed per [`FAILURE_WINDOW`].
const MAX_FAILURES: usize = 5;
const FAILURE_WINDOW: Duration = Duration::from_secs(60);
/// Access requests waiting at once; a ninth is refused.
const MAX_REQUESTS: usize = 8;
/// How long a request, and its code, lasts.
const REQUEST_TTL: Duration = Duration::from_secs(10 * 60);
/// Crockford's base32: no I, L, O or U.
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// Characters in a request's code.
const CODE_LEN: usize = 8;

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
    /// Eight access requests already wait.
    TooManyRequests,
}

/// Where a phone reaches the daemon, known once TCP+TLS is serving.
#[derive(Clone, Debug)]
pub(crate) struct Endpoint {
    pub fingerprint: String,
    pub endpoints: Vec<ApiEndpoint>,
    pub listen: String,
}

#[derive(Debug)]
struct Invite {
    hash: String,
    /// What the device that spends it will be allowed to do.
    scopes: DeviceScopes,
    expires: Instant,
}

#[derive(Debug)]
enum Standing {
    Waiting,
    /// Being approved: the device is being made.
    Approving,
    Approved(PairedDevice),
    Denied,
}

#[derive(Debug)]
struct Request {
    id: String,
    secret_hash: String,
    name: String,
    /// Eight characters of [`CROCKFORD`].
    code: String,
    created_at: UnixMillis,
    expires_at: UnixMillis,
    expires: Instant,
    fingerprint: String,
    standing: Standing,
}

impl Request {
    fn view(&self) -> AccessRequest {
        AccessRequest {
            id: self.id.clone(),
            name: self.name.clone(),
            code: show_code(&self.code),
            created_at: self.created_at,
            expires_at: self.expires_at,
            fingerprint: self.fingerprint.clone(),
        }
    }
}

/// `ABCD-EFGH`.
fn show_code(code: &str) -> String {
    let (head, tail) = code.split_at(code.len().min(CODE_LEN / 2));
    format!("{head}-{tail}")
}

/// A typed code as stored: upper case, no dashes or spaces, and Crockford's look-alikes folded
/// (`O` is `0`, `I` and `L` are `1`). `None` when it cannot be a code.
fn normalize_code(text: &str) -> Option<String> {
    let code: String = text
        .chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        })
        .collect();
    (code.len() == CODE_LEN && code.bytes().all(|b| CROCKFORD.contains(&b))).then_some(code)
}

#[derive(Debug, Default)]
struct State {
    endpoint: Option<Endpoint>,
    invites: Vec<Invite>,
    failures: VecDeque<Instant>,
    requests: Vec<Request>,
}

impl State {
    /// Forget the failures that left the window, and say whether too many remain.
    fn locked_out(&mut self, now: Instant) -> bool {
        self.failures
            .retain(|at| now.duration_since(*at) < FAILURE_WINDOW);
        self.failures.len() >= MAX_FAILURES
    }

    fn forget_expired(&mut self, now: Instant) {
        self.requests.retain(|request| request.expires > now);
    }

    fn waiting(&self) -> Vec<AccessRequest> {
        self.requests
            .iter()
            .filter(|request| matches!(request.standing, Standing::Waiting))
            .map(Request::view)
            .collect()
    }
}

/// The outstanding pairing secrets.
#[derive(Debug)]
pub(crate) struct Pairing {
    ttl: Duration,
    request_ttl: Duration,
    state: Mutex<State>,
    /// Counts changes to the waiting requests, for `pairing.subscribeRequests`.
    changes: tokio::sync::watch::Sender<u64>,
}

impl Pairing {
    pub(crate) fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            request_ttl: REQUEST_TTL,
            state: Mutex::new(State::default()),
            changes: tokio::sync::watch::channel(0).0,
        }
    }

    /// Requests that last `ttl` instead of ten minutes (tests).
    #[cfg(test)]
    fn with_request_ttl(mut self, ttl: Duration) -> Self {
        self.request_ttl = ttl;
        self
    }

    fn changed(&self) {
        self.changes.send_modify(|count| *count += 1);
    }

    /// A feed that ticks whenever the waiting requests change.
    pub(crate) fn watch_requests(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// The requests waiting for approval, oldest first.
    pub(crate) fn requests(&self) -> Vec<AccessRequest> {
        let mut state = self.state();
        state.forget_expired(Instant::now());
        state.waiting()
    }

    /// A device asks to be let in. Returns its ticket.
    pub(crate) fn request(&self, name: &str) -> Result<AccessTicket, Refusal> {
        let id = to_hex(&random_bytes().map_err(|_| Refusal::Unavailable)?[..16]);
        let secret = to_hex(&random_bytes().map_err(|_| Refusal::Unavailable)?);
        let now = Instant::now();
        let ticket = {
            let mut state = self.state();
            let endpoint = state.endpoint.clone().ok_or(Refusal::Unavailable)?;
            state.forget_expired(now);
            if state.locked_out(now) {
                return Err(Refusal::TooManyAttempts);
            }
            if state.requests.len() >= MAX_REQUESTS {
                return Err(Refusal::TooManyRequests);
            }
            // A code no other request holds.
            let code = loop {
                let bytes = random_bytes().map_err(|_| Refusal::Unavailable)?;
                let code: String = bytes[..CODE_LEN]
                    .iter()
                    .map(|b| char::from(CROCKFORD[usize::from(b & 31)]))
                    .collect();
                if state.requests.iter().all(|request| request.code != code) {
                    break code;
                }
            };
            let created_at = UnixMillis::now();
            let ttl_ms = i64::try_from(self.request_ttl.as_millis()).unwrap_or(i64::MAX);
            let expires_at = created_at.plus_millis(ttl_ms);
            state.requests.push(Request {
                id: id.clone(),
                secret_hash: sha256_hex(&secret),
                name: name.to_owned(),
                code: code.clone(),
                created_at,
                expires_at,
                expires: now + self.request_ttl,
                fingerprint: endpoint.fingerprint.clone(),
                standing: Standing::Waiting,
            });
            AccessTicket {
                id,
                secret,
                code: show_code(&code),
                expires_at,
                fingerprint: endpoint.fingerprint,
            }
        };
        self.changed();
        Ok(ticket)
    }

    /// How a request stands, for the device that made it. An answer that is final is given once.
    pub(crate) fn poll(&self, id: &str, secret: &str) -> AccessOutcome {
        let now = Instant::now();
        let presented = sha256_hex(secret);
        let mut state = self.state();
        state.forget_expired(now);
        let Some(n) = state
            .requests
            .iter()
            .position(|request| request.id == id && hashes_equal(&request.secret_hash, &presented))
        else {
            return AccessOutcome::Expired;
        };
        match &state.requests[n].standing {
            Standing::Waiting | Standing::Approving => AccessOutcome::Pending,
            Standing::Approved(_) | Standing::Denied => match state.requests.remove(n).standing {
                Standing::Approved(paired) => AccessOutcome::Approved { paired },
                _ => AccessOutcome::Denied,
            },
        }
    }

    /// An approver entered (or confirmed) `code`: take the request it names, or count a failure.
    /// Returns the request's id and the device's name. [`Self::settle`] finishes it.
    pub(crate) fn claim(&self, code: &str) -> Result<(String, String), Refusal> {
        let now = Instant::now();
        let mut state = self.state();
        state.forget_expired(now);
        if state.locked_out(now) {
            return Err(Refusal::TooManyAttempts);
        }
        let typed = normalize_code(code);
        // Compare against every request, so how long this takes does not say which one matched.
        let mut found = None;
        for (n, request) in state.requests.iter().enumerate() {
            let same = typed
                .as_deref()
                .is_some_and(|typed| hashes_equal(&request.code, typed));
            if same && matches!(request.standing, Standing::Waiting) {
                found = Some(n);
            }
        }
        let Some(n) = found else {
            state.failures.push_back(now);
            return Err(Refusal::Invalid);
        };
        state.requests[n].standing = Standing::Approving;
        let claimed = (state.requests[n].id.clone(), state.requests[n].name.clone());
        drop(state);
        self.changed();
        Ok(claimed)
    }

    /// The device was made: hand it to the waiting request. `None`: it could not be made, so the
    /// request waits again.
    pub(crate) fn settle(&self, id: &str, paired: Option<PairedDevice>) {
        {
            let mut state = self.state();
            if let Some(request) = state.requests.iter_mut().find(|request| request.id == id) {
                request.standing = match paired {
                    Some(paired) => Standing::Approved(paired),
                    None => Standing::Waiting,
                };
            }
        }
        self.changed();
    }

    /// Turn a request down; the device learns on its next poll. Whether one was waiting.
    pub(crate) fn deny(&self, id: &str) -> bool {
        let found = {
            let mut state = self.state();
            state.forget_expired(Instant::now());
            state
                .requests
                .iter_mut()
                .find(|request| request.id == id && matches!(request.standing, Standing::Waiting))
                .map(|request| request.standing = Standing::Denied)
                .is_some()
        };
        if found {
            self.changed();
        }
        found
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
        state.requests.clear();
        drop(state);
        self.changed();
    }

    pub(crate) fn endpoint(&self) -> Option<Endpoint> {
        self.state().endpoint.clone()
    }

    /// A new one-time secret, as the invite to show; the device that pairs with it gets `scopes`.
    pub(crate) fn begin(&self, scopes: DeviceScopes) -> Result<PairingInvite, Refusal> {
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
            scopes,
            expires: now + self.ttl,
        });
        let payload = PairingPayload {
            secret,
            fingerprint: endpoint.fingerprint.clone(),
            addresses: endpoint
                .endpoints
                .iter()
                .map(|e| e.address.clone())
                .collect(),
            kinds: endpoint.endpoints.iter().map(|e| e.kind).collect(),
        };
        let ttl_ms = i64::try_from(self.ttl.as_millis()).unwrap_or(i64::MAX);
        Ok(PairingInvite {
            payload: payload.encode(),
            expires_at: UnixMillis::now().plus_millis(ttl_ms),
            fingerprint: endpoint.fingerprint,
            addresses: endpoint.endpoints.into_iter().map(|e| e.address).collect(),
        })
    }

    /// Spend `secret`: it matched an unexpired invite, which is gone now. Returns the scopes the
    /// invite was made with.
    pub(crate) fn complete(&self, secret: &str) -> Result<DeviceScopes, Refusal> {
        let now = Instant::now();
        let mut state = self.state();
        state.invites.retain(|invite| invite.expires > now);
        if state.locked_out(now) {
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
            let invite = state.invites.remove(n);
            return Ok(invite.scopes);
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
            endpoints: vec![ApiEndpoint {
                kind: ot_api::EndpointKind::Lan,
                address: "127.0.0.1:7420".to_owned(),
                https: false,
            }],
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
        let secret = secret_of(
            &pairing
                .begin(DeviceScopes::FULL)
                .map_err(|r| anyhow::anyhow!("{r:?}"))?,
        )?;
        assert_eq!(pairing.complete(&secret), Ok(DeviceScopes::FULL));
        assert_eq!(pairing.complete(&secret), Err(Refusal::Invalid));
        Ok(())
    }

    #[test]
    fn a_secret_hands_its_scopes_to_the_device() -> anyhow::Result<()> {
        let pairing = pairing(Duration::from_secs(60));
        let standard = ot_api::domain::DevicePreset::Standard.scopes();
        let secret = secret_of(
            &pairing
                .begin(standard)
                .map_err(|r| anyhow::anyhow!("{r:?}"))?,
        )?;
        assert_eq!(pairing.complete(&secret), Ok(standard));
        Ok(())
    }

    #[test]
    fn a_secret_expires() -> anyhow::Result<()> {
        let pairing = pairing(Duration::from_millis(20));
        let secret = secret_of(
            &pairing
                .begin(DeviceScopes::FULL)
                .map_err(|r| anyhow::anyhow!("{r:?}"))?,
        )?;
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(pairing.complete(&secret), Err(Refusal::Invalid));
        assert_eq!(pairing.outstanding(), 0);
        Ok(())
    }

    #[test]
    fn guessing_locks_pairing_out_and_drops_every_secret() -> anyhow::Result<()> {
        let pairing = pairing(Duration::from_secs(60));
        let secret = secret_of(
            &pairing
                .begin(DeviceScopes::FULL)
                .map_err(|r| anyhow::anyhow!("{r:?}"))?,
        )?;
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
        assert!(matches!(
            pairing.begin(DeviceScopes::FULL),
            Err(Refusal::Unavailable)
        ));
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

    fn paired() -> PairedDevice {
        PairedDevice {
            device: ot_api::domain::Device {
                id: ot_api::domain::DeviceId::new_v7(),
                name: "iPad".to_owned(),
                created_at: UnixMillis(0),
                last_seen_at: None,
                scopes: DeviceScopes::FULL,
            },
            token: "id.secret".to_owned(),
        }
    }

    #[test]
    fn a_request_is_approved_by_its_code_and_the_device_gets_its_token_once() {
        let pairing = pairing(Duration::from_secs(60));
        let ticket = pairing.request("iPad").expect("ticket");
        assert_eq!(ticket.code.len(), 9, "ABCD-EFGH");
        assert_eq!(pairing.requests().len(), 1);
        assert_eq!(
            pairing.poll(&ticket.id, &ticket.secret),
            AccessOutcome::Pending
        );
        // Typed in lower case, without the dash, and with look-alikes.
        let typed = ticket.code.replace('-', "").to_lowercase();
        let (id, name) = pairing.claim(&typed).expect("claimed");
        assert_eq!((id.as_str(), name.as_str()), (ticket.id.as_str(), "iPad"));
        assert!(pairing.requests().is_empty(), "no longer waiting");
        pairing.settle(&id, Some(paired()));
        assert!(matches!(
            pairing.poll(&ticket.id, &ticket.secret),
            AccessOutcome::Approved { .. }
        ));
        assert_eq!(
            pairing.poll(&ticket.id, &ticket.secret),
            AccessOutcome::Expired,
            "the token comes once"
        );
    }

    #[test]
    fn a_wrong_secret_learns_nothing_and_a_denial_is_told_once() {
        let pairing = pairing(Duration::from_secs(60));
        let ticket = pairing.request("iPad").expect("ticket");
        assert_eq!(pairing.poll(&ticket.id, "wrong"), AccessOutcome::Expired);
        assert!(pairing.deny(&ticket.id));
        assert!(
            !pairing.deny(&ticket.id),
            "a settled request cannot be denied again"
        );
        assert_eq!(
            pairing.poll(&ticket.id, &ticket.secret),
            AccessOutcome::Denied
        );
        assert_eq!(
            pairing.poll(&ticket.id, &ticket.secret),
            AccessOutcome::Expired
        );
    }

    #[test]
    fn a_wrong_code_is_refused() {
        let pairing = pairing(Duration::from_secs(60));
        pairing.request("iPad").expect("ticket");
        assert_eq!(pairing.claim("ZZZZZZZZ"), Err(Refusal::Invalid));
        assert_eq!(pairing.claim("short"), Err(Refusal::Invalid));
        assert_eq!(pairing.requests().len(), 1, "the request still waits");
    }

    #[test]
    fn an_expired_request_cannot_be_approved() {
        let pairing = pairing(Duration::from_secs(60)).with_request_ttl(Duration::from_millis(30));
        let ticket = pairing.request("iPad").expect("ticket");
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(pairing.claim(&ticket.code), Err(Refusal::Invalid));
        assert_eq!(
            pairing.poll(&ticket.id, &ticket.secret),
            AccessOutcome::Expired
        );
        assert!(pairing.requests().is_empty());
    }

    #[test]
    fn at_most_eight_requests_wait() {
        let pairing = pairing(Duration::from_secs(60));
        for n in 0..MAX_REQUESTS {
            pairing.request(&format!("device {n}")).expect("room");
        }
        assert_eq!(pairing.request("one more"), Err(Refusal::TooManyRequests));
        // Denying one frees nothing until it is told; a settled-and-claimed one does.
        let id = pairing.requests()[0].id.clone();
        assert!(pairing.deny(&id));
        assert_eq!(pairing.request("still full"), Err(Refusal::TooManyRequests));
    }

    #[test]
    fn five_wrong_codes_lock_approval_and_new_requests() {
        let pairing = pairing(Duration::from_secs(60));
        let ticket = pairing.request("iPad").expect("ticket");
        for _ in 0..MAX_FAILURES {
            assert_eq!(pairing.claim("ZZZZZZZZ"), Err(Refusal::Invalid));
        }
        // Even the right code is refused now, and nobody new may ask.
        assert_eq!(pairing.claim(&ticket.code), Err(Refusal::TooManyAttempts));
        assert_eq!(pairing.request("another"), Err(Refusal::TooManyAttempts));
    }

    #[test]
    fn a_failed_device_creation_puts_the_request_back() {
        let pairing = pairing(Duration::from_secs(60));
        let ticket = pairing.request("iPad").expect("ticket");
        let (id, _) = pairing.claim(&ticket.code).expect("claimed");
        pairing.settle(&id, None);
        assert_eq!(pairing.requests().len(), 1);
    }

    #[test]
    fn codes_fold_look_alikes() {
        assert_eq!(normalize_code("abcd-efgh").as_deref(), Some("ABCDEFGH"));
        assert_eq!(normalize_code("0123 4567").as_deref(), Some("01234567"));
        assert_eq!(normalize_code("OIL0OIL0").as_deref(), Some("01100110"));
        assert_eq!(normalize_code("ABCDEFGU"), None, "U is not in the alphabet");
        assert_eq!(normalize_code("ABC"), None);
    }
}
