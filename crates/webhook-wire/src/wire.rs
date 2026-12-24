//! The shapes and limits both ends agree on.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The largest request body the relay keeps: 1 MiB. A larger one is recorded without its body.
pub const MAX_BODY: u64 = 1024 * 1024;
/// How long a delivery waits for `otd`: 24 hours.
pub const TTL_MS: u64 = 24 * 60 * 60 * 1000;
/// An account `otd` has not been here for this long is forgotten with its tokens: 30 days.
pub const ACCOUNT_IDLE_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// How far a signed request's timestamp may be from the relay's clock: 300 seconds.
pub const SIGNATURE_WINDOW_MS: u64 = 300 * 1000;
/// Requests per token per minute before the relay answers 429.
pub const RATE_PER_MINUTE: u32 = 60;
/// Tokens one account may hold.
pub const MAX_TOKENS: usize = 512;
/// Unacknowledged deliveries one account may hold; past it a sender gets 503.
pub const MAX_PENDING: usize = 500;
/// Refused-request records (metadata only) kept per account; past it a refusal is not recorded.
pub const MAX_REFUSED: usize = 200;
/// The largest body of a request from `otd`.
pub const MAX_OTD_BODY: usize = 64 * 1024;
/// The longest a pull waits when there is nothing: 25 seconds.
pub const MAX_WAIT_SECS: u64 = 25;
/// Deliveries one pull returns.
pub const PULL_LIMIT: usize = 100;

/// What became of a request to `/h/<token>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeliveryStatus {
    /// Stored whole.
    Accepted,
    /// Over [`MAX_BODY`]: only the method and headers were kept.
    TooLarge,
    /// Over [`RATE_PER_MINUTE`] for its token: only the method and headers were kept.
    RateLimited,
}

/// `PUT /v1/account`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterAccount {
    /// The X25519 public key deliveries are sealed to, hex.
    pub seal_key: String,
}

/// The reply to registering.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountRegistered {
    /// The account id: [`ot_relay_wire::account_id`] of the Ed25519 key.
    pub account: String,
}

/// The reply to `POST /h/<token>` when it was recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub id: u64,
}

/// One delivery as a pull returns it. Only `sealed` is secret, and it is sealed to `otd`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PulledDelivery {
    /// Ordered: a later request has a larger id. Acknowledge with it.
    pub id: u64,
    /// `sha256` of the token the request used, hex: which webhook it was for.
    pub token_hash: String,
    /// The relay's clock, in milliseconds since the epoch.
    pub received_at: u64,
    pub status: DeliveryStatus,
    /// The request body's length in bytes, as sent (a refused one has no body kept).
    pub size: u64,
    /// The [`SealedRequest`] sealed to `otd`'s key, base64.
    pub sealed: String,
}

/// The reply to a pull.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pull {
    /// Everything not yet acknowledged, oldest first, up to [`PULL_LIMIT`].
    pub deliveries: Vec<PulledDelivery>,
    /// Deliveries that reached [`TTL_MS`] before `otd` ever pulled them, since the account was made.
    /// It only grows: `otd` compares it with the last one it saw to show a gap notice.
    pub expired_total: u64,
    /// Requests the relay could not even record, since the account was made: a full mailbox.
    pub dropped_total: u64,
}

/// What is sealed: the whole request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SealedRequest {
    pub method: String,
    pub headers: Vec<(String, String)>,
    /// The body, base64; empty when the request was refused.
    pub body: String,
    pub received_at: u64,
}

/// A webhook's token: the account, a dot and 48 hex digits of randomness. The account in front is
/// what lets the Worker route the request to its Durable Object without any index.
#[must_use]
pub fn new_token(account: &str, random: &[u8; 24]) -> String {
    format!("{account}.{}", ot_relay_wire::to_hex(random))
}

/// The account a token names, if it is shaped like one.
#[must_use]
pub fn token_account(token: &str) -> Option<&str> {
    let (account, secret) = token.split_once('.')?;
    (ot_relay_wire::is_account_id(account)
        && secret.len() == 48
        && secret
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    .then_some(account)
}

/// What the relay stores of a token: its sha256, hex.
#[must_use]
pub fn token_hash(token: &str) -> String {
    ot_relay_wire::to_hex(&Sha256::digest(token.as_bytes()))
}

/// Whether `text` is a [`token_hash`].
#[must_use]
pub fn is_token_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
