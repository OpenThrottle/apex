//! The webhook relay's contract and its logic (plan 01a2a1b8, W3 to W6; it amends ADR-15 for webhook
//! ingress only).
//!
//! A sender `POST`s to `/h/<token>` on the relay. The relay holds **no secret and cannot read the
//! request**: it seals method, headers and body to the X25519 key `otd` registered ([`seal`]) and keeps
//! the result for 24 hours. `otd` pulls over HTTPS (a long poll), writes each delivery durably and
//! acknowledges it with a `DELETE`. Every request `otd` makes is signed with the account's Ed25519
//! key ([`sign`]); the account is the hash of that key, so there is nothing to look up and nothing
//! secret to leak.
//!
//! This crate has no IO and no clock. [`relay::Relay`] is the whole decision logic behind the
//! [`store::Store`] trait, so the Cloudflare Worker (a Durable Object per account, in
//! `applications/relay`, built for wasm32 and outside the native gate), `otd` and the tests share one
//! implementation. [`store::MemoryStore`] is what the tests, and nothing else, run it on.
//!
//! # Endpoints
//!
//! Public: `POST /h/<token>`: 202 stored, 404 unknown or revoked token, 413 over [`MAX_BODY`], 429 over
//! [`RATE_PER_MINUTE`] for that token, 503 when the mailbox is full. The oversized and rate-capped
//! ones are still recorded, as metadata without a body, so `otd` can show them.
//!
//! Signed, for `otd` (`x-ot-key`, `x-ot-timestamp`, `x-ot-signature`):
//!
//! | Request | Does |
//! | --- | --- |
//! | `PUT /v1/account` | register the account and its [`wire::RegisterAccount`] seal key |
//! | `DELETE /v1/account` | forget the account, its tokens and deliveries |
//! | `PUT /v1/tokens/<sha256 of the token>` | accept that token |
//! | `DELETE /v1/tokens/<sha256>` | revoke it, dropping what it had queued |
//! | `GET /v1/deliveries?wait=<s>` | every unacknowledged delivery, long-polling up to 25 s when none |
//! | `DELETE /v1/deliveries/<id>` | acknowledge one |
//!
//! A signed request is good for 300 seconds; every one of them is idempotent, so a replay inside the
//! window changes nothing.

pub mod relay;
pub mod seal;
pub mod sign;
pub mod store;
pub mod wire;

pub use relay::{Relay, Request, Response};
pub use store::{MemoryStore, Store};
pub use wire::*;
