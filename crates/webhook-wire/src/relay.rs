//! The mailbox: every decision the relay makes for one account, with no IO and no clock.
//!
//! The Worker turns an HTTP request into a [`Request`], calls [`Relay::handle`] with its clock and 32
//! fresh random bytes, and turns the [`Response`] back. A long poll that found nothing comes back with
//! [`Response::retry_for_ms`] set: the Worker sleeps a moment and calls `handle` again until that long
//! has passed.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ot_relay_wire::{account_id, from_hex};

use crate::seal;
use crate::sign::{self, SignedHeaders};
use crate::store::{Account, Delivery, Store};
use crate::wire::{
    ACCOUNT_IDLE_MS, AccountRegistered, DeliveryStatus, MAX_BODY, MAX_OTD_BODY, MAX_PENDING,
    MAX_REFUSED, MAX_TOKENS, MAX_WAIT_SECS, PULL_LIMIT, Pull, PulledDelivery, RATE_PER_MINUTE,
    Receipt, RegisterAccount, SIGNATURE_WINDOW_MS, SealedRequest, TTL_MS, is_token_hash,
    token_account, token_hash,
};

/// An HTTP request, as much as the relay looks at.
#[derive(Clone, Debug, Default)]
pub struct Request {
    pub method: String,
    /// The path and query, as sent: `/v1/deliveries?wait=20`.
    pub target: String,
    /// Header names in any case.
    pub headers: Vec<(String, String)>,
    /// The body. For a public hook over [`MAX_BODY`] the Worker need not read it: leave this empty.
    pub body: Vec<u8>,
    /// The body's length as the sender declared or the Worker counted. `0` means `body.len()`.
    pub body_len: u64,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn len(&self) -> u64 {
        self.body_len.max(self.body.len() as u64)
    }

    fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or("")
    }

    fn query(&self, name: &str) -> Option<&str> {
        let query = self.target.split_once('?')?.1;
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
    }
}

/// An HTTP response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// JSON, or empty.
    pub body: Vec<u8>,
    /// Set on an empty long poll: the caller may call `handle` again with the same request for this
    /// many milliseconds, and answers with the first response that has this unset.
    pub retry_for_ms: Option<u64>,
}

impl Response {
    fn status(status: u16) -> Self {
        Self {
            status,
            body: Vec::new(),
            retry_for_ms: None,
        }
    }

    fn error(status: u16, message: &str) -> Self {
        Self {
            status,
            body: serde_json::to_vec(&serde_json::json!({ "error": message })).unwrap_or_default(),
            retry_for_ms: None,
        }
    }

    fn json<T: serde::Serialize>(status: u16, value: &T) -> Self {
        match serde_json::to_vec(value) {
            Ok(body) => Self {
                status,
                body,
                retry_for_ms: None,
            },
            Err(_) => Self::status(500),
        }
    }
}

/// One account's mailbox over a [`Store`].
#[derive(Debug)]
pub struct Relay<S> {
    store: S,
}

impl<S: Store> Relay<S> {
    #[must_use]
    pub fn new(store: S) -> Self {
        Self { store }
    }

    #[must_use]
    pub fn store(&self) -> &S {
        &self.store
    }

    /// Answer one request. `entropy` is 32 fresh random bytes (only a stored request uses them).
    pub fn handle(&mut self, now: u64, entropy: [u8; 32], request: &Request) -> Response {
        self.forget_if_idle(now);
        let path = request.path();
        if let Some(token) = path.strip_prefix("/h/") {
            self.hook(now, entropy, request, token)
        } else if path.starts_with("/v1/") {
            self.otd(now, request)
        } else {
            Response::error(404, "not found")
        }
    }

    /// Housekeeping for the Worker's alarm: expire old deliveries, forget an idle account. Returns when
    /// to run again, or `None` once the account is gone.
    pub fn housekeeping(&mut self, now: u64) -> Option<u64> {
        self.forget_if_idle(now);
        self.sweep(now);
        self.store.account().map(|_| now + 60 * 60 * 1000)
    }

    fn forget_if_idle(&mut self, now: u64) {
        if let Some(account) = self.store.account()
            && now.saturating_sub(account.last_seen) > ACCOUNT_IDLE_MS
        {
            self.store.wipe();
        }
    }

    /// Delete what passed 24 hours, counting what `otd` never saw.
    fn sweep(&mut self, now: u64) {
        let unseen = self.store.expire(now.saturating_sub(TTL_MS));
        if unseen > 0
            && let Some(mut account) = self.store.account()
        {
            account.expired_total += unseen;
            self.store.set_account(account);
        }
    }

    fn hook(&mut self, now: u64, entropy: [u8; 32], request: &Request, token: &str) -> Response {
        // Unknown, malformed and revoked all look the same, and nothing about them is recorded.
        let Some(account) = self.store.account() else {
            return Response::error(404, "not found");
        };
        let hash = token_hash(token);
        if token_account(token).is_none()
            || token_account(token) != Some(account_id(&account.sign_key).as_str())
            || !self.store.has_token(&hash)
        {
            return Response::error(404, "not found");
        }
        if !request.method.eq_ignore_ascii_case("POST") {
            return Response::error(405, "POST only");
        }
        self.sweep(now);
        let size = request.len();
        let refusal = if self.store.count_request(&hash, now / 60_000) > RATE_PER_MINUTE {
            Some((DeliveryStatus::RateLimited, 429, "too many requests"))
        } else if size > MAX_BODY {
            Some((DeliveryStatus::TooLarge, 413, "body too large"))
        } else {
            None
        };
        if refusal.is_none() && self.store.pending_count() >= MAX_PENDING
            || refusal.is_some() && self.store.refused_count() >= MAX_REFUSED
        {
            // Nowhere to record it: say so in a counter.
            let mut account = account;
            account.dropped_total += 1;
            self.store.set_account(account);
            return match refusal {
                Some((_, status, message)) => Response::error(status, message),
                None => Response::error(503, "mailbox full"),
            };
        }
        let (status, body) = match refusal {
            Some((status, _, _)) => (status, Vec::new()),
            None => (DeliveryStatus::Accepted, request.body.clone()),
        };
        let sealed_request = SealedRequest {
            method: request.method.clone(),
            headers: request.headers.clone(),
            body: STANDARD.encode(&body),
            received_at: now,
        };
        let sealed = serde_json::to_vec(&sealed_request)
            .ok()
            .and_then(|plain| seal::seal(&account.seal_key, entropy, &plain));
        let Some(sealed) = sealed else {
            return Response::error(500, "could not seal");
        };
        let id = self.store.next_id();
        self.store.insert(Delivery {
            id,
            token_hash: hash,
            received_at: now,
            status,
            size,
            sealed,
            seen: false,
        });
        match refusal {
            Some((_, code, message)) => Response::error(code, message),
            None => Response::json(202, &Receipt { id }),
        }
    }

    fn otd(&mut self, now: u64, request: &Request) -> Response {
        if request.body.len() > MAX_OTD_BODY {
            return Response::error(413, "body too large");
        }
        let (Some(key), Some(timestamp), Some(signature)) = (
            request.header(sign::KEY_HEADER),
            request
                .header(sign::TIMESTAMP_HEADER)
                .and_then(|t| t.parse::<u64>().ok()),
            request.header(sign::SIGNATURE_HEADER),
        ) else {
            return Response::error(401, "this request is not signed");
        };
        let headers = SignedHeaders {
            key: key.to_owned(),
            timestamp,
            signature: signature.to_owned(),
        };
        let Some(key) =
            sign::verify_request(&headers, &request.method, &request.target, &request.body)
        else {
            return Response::error(401, "bad signature");
        };
        if now.abs_diff(timestamp) > SIGNATURE_WINDOW_MS {
            return Response::error(401, "stale timestamp");
        }
        let method = request.method.to_ascii_uppercase();
        let path = request.path();
        if method == "PUT" && path == "/v1/account" {
            return self.register(now, key, &request.body);
        }
        let Some(mut account) = self.store.account().filter(|a| a.sign_key == key) else {
            return Response::error(401, "this key has no account here");
        };
        account.last_seen = now;
        self.store.set_account(account);
        match (
            method.as_str(),
            path.trim_start_matches("/v1/").split_once('/'),
        ) {
            ("DELETE", None) if path == "/v1/account" => {
                self.store.wipe();
                Response::status(204)
            }
            ("PUT", Some(("tokens", hash))) if is_token_hash(hash) => {
                if !self.store.has_token(hash) && self.store.token_count() >= MAX_TOKENS {
                    return Response::error(409, "too many tokens");
                }
                self.store.add_token(hash);
                Response::status(204)
            }
            ("DELETE", Some(("tokens", hash))) if is_token_hash(hash) => {
                self.store.remove_token(hash);
                self.store.remove_for_token(hash);
                Response::status(204)
            }
            ("DELETE", Some(("deliveries", id))) => match id.parse::<u64>() {
                Ok(id) => {
                    self.store.remove(id);
                    Response::status(204)
                }
                Err(_) => Response::error(400, "bad delivery id"),
            },
            ("GET", None) if path == "/v1/deliveries" => self.pull(now, request),
            _ => Response::error(404, "not found"),
        }
    }

    fn register(&mut self, now: u64, key: [u8; 32], body: &[u8]) -> Response {
        let Some(seal_key) = serde_json::from_slice::<RegisterAccount>(body)
            .ok()
            .and_then(|r| from_hex(&r.seal_key))
            .and_then(|k| <[u8; 32]>::try_from(k).ok())
        else {
            return Response::error(400, "a sealKey of 32 bytes in hex is required");
        };
        let previous = self.store.account();
        if previous.as_ref().is_some_and(|a| a.sign_key != key) {
            return Response::error(409, "another key holds this account");
        }
        let (expired_total, dropped_total) =
            previous.map_or((0, 0), |a| (a.expired_total, a.dropped_total));
        self.store.set_account(Account {
            sign_key: key,
            seal_key,
            last_seen: now,
            expired_total,
            dropped_total,
        });
        Response::json(
            200,
            &AccountRegistered {
                account: account_id(&key),
            },
        )
    }

    fn pull(&mut self, now: u64, request: &Request) -> Response {
        self.sweep(now);
        let Some(account) = self.store.account() else {
            return Response::error(401, "no account");
        };
        let found = self.store.list(PULL_LIMIT);
        if found.is_empty() {
            let wait = request
                .query("wait")
                .and_then(|w| w.parse::<u64>().ok())
                .unwrap_or(0)
                .min(MAX_WAIT_SECS);
            let mut response = Response::json(
                200,
                &Pull {
                    deliveries: Vec::new(),
                    expired_total: account.expired_total,
                    dropped_total: account.dropped_total,
                },
            );
            if wait > 0 {
                response.retry_for_ms = Some(wait * 1000);
            }
            return response;
        }
        let ids: Vec<u64> = found.iter().map(|d| d.id).collect();
        self.store.mark_seen(&ids);
        let deliveries = found
            .into_iter()
            .map(|d| PulledDelivery {
                id: d.id,
                token_hash: d.token_hash,
                received_at: d.received_at,
                status: d.status,
                size: d.size,
                sealed: STANDARD.encode(d.sealed),
            })
            .collect();
        Response::json(
            200,
            &Pull {
                deliveries,
                expired_total: account.expired_total,
                dropped_total: account.dropped_total,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemoryStore;
    use crate::wire::new_token;
    use ot_relay_wire::to_hex;

    const SIGN_SEED: [u8; 32] = [11; 32];
    const SEAL_SECRET: [u8; 32] = [22; 32];
    const NOW: u64 = 1_800_000_000_000;

    struct Rig {
        relay: Relay<MemoryStore>,
        account: String,
        token: String,
    }

    fn signed(method: &str, target: &str, body: &[u8], now: u64) -> Request {
        let headers = sign::sign_request(&SIGN_SEED, method, target, now, body);
        Request {
            method: method.into(),
            target: target.into(),
            headers: headers
                .pairs()
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect(),
            body: body.to_vec(),
            body_len: 0,
        }
    }

    fn hook(token: &str, body: &[u8]) -> Request {
        Request {
            method: "POST".into(),
            target: format!("/h/{token}"),
            headers: vec![("X-Event".into(), "push".into())],
            body: body.to_vec(),
            body_len: 0,
        }
    }

    impl Rig {
        fn new() -> Self {
            let mut relay = Relay::new(MemoryStore::new());
            let key = seal::public_key(&SEAL_SECRET);
            let body = serde_json::to_vec(&RegisterAccount {
                seal_key: to_hex(&key),
            })
            .expect("json");
            let response = relay.handle(NOW, [1; 32], &signed("PUT", "/v1/account", &body, NOW));
            assert_eq!(response.status, 200);
            let account = account_id(&sign::public_key(&SIGN_SEED));
            let token = new_token(&account, &[5; 24]);
            let rig = Self {
                relay,
                account,
                token,
            };
            let mut rig = rig;
            assert_eq!(
                rig.otd(
                    "PUT",
                    &format!("/v1/tokens/{}", token_hash(&rig.token)),
                    NOW
                )
                .status,
                204
            );
            rig
        }

        fn otd(&mut self, method: &str, target: &str, now: u64) -> Response {
            self.relay
                .handle(now, [2; 32], &signed(method, target, b"", now))
        }

        fn post(&mut self, body: &[u8], now: u64) -> Response {
            self.relay
                .handle(now, [3; 32], &hook(&self.token.clone(), body))
        }

        fn pull(&mut self, now: u64) -> Pull {
            let response = self.otd("GET", "/v1/deliveries", now);
            assert_eq!(response.status, 200);
            serde_json::from_slice(&response.body).expect("pull")
        }
    }

    fn open(delivery: &PulledDelivery) -> SealedRequest {
        let sealed = STANDARD.decode(&delivery.sealed).expect("base64");
        serde_json::from_slice(&seal::open(&SEAL_SECRET, &sealed).expect("opens")).expect("json")
    }

    #[test]
    fn a_hook_is_accepted_sealed_and_only_otd_reads_it() {
        let mut rig = Rig::new();
        assert_eq!(rig.account.len(), 32);
        let response = rig.post(b"{\"secret\":\"plain-text-marker\"}", NOW + 1);
        assert_eq!(response.status, 202);
        let raw = rig.relay.store().raw_bytes();
        assert!(!raw.windows(12).any(|w| w == b"plain-text-m"));
        let pull = rig.pull(NOW + 2);
        assert_eq!(pull.deliveries.len(), 1);
        let sealed = open(&pull.deliveries[0]);
        assert_eq!(sealed.method, "POST");
        assert_eq!(
            sealed.headers,
            vec![("X-Event".to_owned(), "push".to_owned())]
        );
        assert_eq!(
            STANDARD.decode(sealed.body).expect("body"),
            b"{\"secret\":\"plain-text-marker\"}"
        );
        assert_eq!(sealed.received_at, NOW + 1);
        // Another key cannot open it.
        let bytes = STANDARD.decode(&pull.deliveries[0].sealed).expect("base64");
        assert_eq!(seal::open(&[99; 32], &bytes), None);
    }

    #[test]
    fn unknown_and_malformed_tokens_are_404_and_record_nothing() {
        let mut rig = Rig::new();
        let other = new_token(&rig.account, &[6; 24]);
        for token in [other.as_str(), "nope", ""] {
            assert_eq!(
                rig.relay.handle(NOW, [3; 32], &hook(token, b"x")).status,
                404
            );
        }
        assert_eq!(rig.relay.store().pending_count(), 0);
        let wrong_account = new_token(&"a".repeat(32), &[5; 24]);
        assert_eq!(
            rig.relay
                .handle(NOW, [3; 32], &hook(&wrong_account, b"x"))
                .status,
            404
        );
    }

    #[test]
    fn a_body_over_the_cap_is_refused_and_kept_as_metadata() {
        let mut rig = Rig::new();
        let mut request = hook(&rig.token.clone(), b"");
        request.body_len = MAX_BODY + 1;
        assert_eq!(rig.relay.handle(NOW, [3; 32], &request).status, 413);
        let big = vec![b'x'; usize::try_from(MAX_BODY).expect("fits") + 1];
        assert_eq!(rig.post(&big, NOW).status, 413);
        // Exactly the cap is fine.
        let exact = vec![b'x'; usize::try_from(MAX_BODY).expect("fits")];
        assert_eq!(rig.post(&exact, NOW).status, 202);
        let pull = rig.pull(NOW);
        let statuses: Vec<_> = pull.deliveries.iter().map(|d| d.status).collect();
        assert_eq!(
            statuses,
            [
                DeliveryStatus::TooLarge,
                DeliveryStatus::TooLarge,
                DeliveryStatus::Accepted
            ]
        );
        assert_eq!(pull.deliveries[0].size, MAX_BODY + 1);
        let refused = open(&pull.deliveries[0]);
        assert_eq!(refused.method, "POST");
        assert_eq!(refused.body, "");
    }

    #[test]
    fn a_token_over_its_rate_is_refused_and_recorded_then_recovers() {
        let mut rig = Rig::new();
        for _ in 0..RATE_PER_MINUTE {
            assert_eq!(rig.post(b"{}", NOW).status, 202);
        }
        assert_eq!(rig.post(b"{}", NOW + 1000).status, 429);
        let pull = rig.pull(NOW + 1000);
        assert_eq!(
            pull.deliveries.last().map(|d| d.status),
            Some(DeliveryStatus::RateLimited)
        );
        // The next minute is a new window.
        assert_eq!(rig.post(b"{}", NOW + 61_000).status, 202);
    }

    #[test]
    fn a_revoked_token_stops_at_once_and_drops_what_it_queued() {
        let mut rig = Rig::new();
        assert_eq!(rig.post(b"{}", NOW).status, 202);
        let target = format!("/v1/tokens/{}", token_hash(&rig.token));
        assert_eq!(rig.otd("DELETE", &target, NOW).status, 204);
        assert_eq!(rig.post(b"{}", NOW).status, 404);
        assert!(rig.pull(NOW).deliveries.is_empty());
        // Revoking twice is fine.
        assert_eq!(rig.otd("DELETE", &target, NOW).status, 204);
    }

    #[test]
    fn an_ack_deletes_and_a_pull_after_reconnect_returns_everything_unacked() {
        let mut rig = Rig::new();
        for n in 0..3 {
            assert_eq!(
                rig.post(format!("{{\"n\":{n}}}").as_bytes(), NOW + n)
                    .status,
                202
            );
        }
        let first = rig.pull(NOW + 10);
        assert_eq!(first.deliveries.len(), 3);
        // otd dropped the connection before acking: the same three come again.
        let again = rig.pull(NOW + 20);
        assert_eq!(again.deliveries, first.deliveries);
        let id = first.deliveries[0].id;
        assert_eq!(
            rig.otd("DELETE", &format!("/v1/deliveries/{id}"), NOW + 30)
                .status,
            204
        );
        let rest = rig.pull(NOW + 40);
        assert_eq!(
            rest.deliveries.iter().map(|d| d.id).collect::<Vec<_>>(),
            [first.deliveries[1].id, first.deliveries[2].id]
        );
        assert_eq!(
            rig.otd("DELETE", &format!("/v1/deliveries/{id}"), NOW + 50)
                .status,
            204
        );
    }

    #[test]
    fn an_empty_pull_long_polls_up_to_the_cap() {
        let mut rig = Rig::new();
        let response = rig.otd("GET", "/v1/deliveries?wait=20", NOW);
        assert_eq!(response.retry_for_ms, Some(20_000));
        let response = rig.otd("GET", "/v1/deliveries?wait=900", NOW);
        assert_eq!(response.retry_for_ms, Some(MAX_WAIT_SECS * 1000));
        assert_eq!(rig.otd("GET", "/v1/deliveries", NOW).retry_for_ms, None);
    }

    #[test]
    fn a_delivery_expires_after_24_hours_and_the_gap_is_reported() {
        let mut rig = Rig::new();
        assert_eq!(rig.post(b"{}", NOW).status, 202);
        assert_eq!(rig.post(b"{}", NOW + 1).status, 202);
        // One was pulled in time (and not acked), one was not seen: only unseen ones count... both
        // were unseen here, so both count.
        let pull = rig.pull(NOW + TTL_MS + 2);
        assert!(pull.deliveries.is_empty());
        assert_eq!(pull.expired_total, 2);
        // Just inside the window still delivers.
        assert_eq!(rig.post(b"{}", NOW + TTL_MS).status, 202);
        let pull = rig.pull(NOW + TTL_MS + 5);
        assert_eq!(pull.deliveries.len(), 1);
        assert_eq!(pull.expired_total, 2);
        // A delivery otd saw and never acked expires without counting as a gap.
        let pull = rig.pull(NOW + 2 * TTL_MS + 100);
        assert!(pull.deliveries.is_empty());
        assert_eq!(pull.expired_total, 2);
    }

    #[test]
    fn an_account_unseen_for_30_days_is_forgotten_with_its_tokens() {
        let mut rig = Rig::new();
        assert_eq!(rig.post(b"{}", NOW).status, 202);
        let later = NOW + ACCOUNT_IDLE_MS + 1;
        assert_eq!(rig.relay.housekeeping(later), None);
        assert_eq!(rig.post(b"{}", later).status, 404);
        assert_eq!(rig.relay.store().pending_count(), 0);
        // A used account is kept alive by each request.
        let mut rig = Rig::new();
        assert_eq!(rig.pull(NOW + ACCOUNT_IDLE_MS - 1).deliveries.len(), 0);
        assert!(
            rig.relay
                .housekeeping(NOW + 2 * ACCOUNT_IDLE_MS - 2)
                .is_some()
        );
    }

    #[test]
    fn an_unsigned_or_wrongly_signed_request_is_refused() {
        let mut rig = Rig::new();
        let unsigned = Request {
            method: "GET".into(),
            target: "/v1/deliveries".into(),
            ..Request::default()
        };
        assert_eq!(rig.relay.handle(NOW, [0; 32], &unsigned).status, 401);

        // Signed for another path, body or method.
        let mut wrong_path = signed("GET", "/v1/deliveries?wait=1", b"", NOW);
        wrong_path.target = "/v1/deliveries".into();
        assert_eq!(rig.relay.handle(NOW, [0; 32], &wrong_path).status, 401);
        let mut wrong_body = signed("PUT", "/v1/account", b"{}", NOW);
        wrong_body.body = b"{\"sealKey\":\"00\"}".to_vec();
        assert_eq!(rig.relay.handle(NOW, [0; 32], &wrong_body).status, 401);
        let mut wrong_method = signed("GET", "/v1/deliveries", b"", NOW);
        wrong_method.method = "DELETE".into();
        assert_eq!(rig.relay.handle(NOW, [0; 32], &wrong_method).status, 401);

        // A stranger's key signs correctly but is not the account's.
        let stranger = sign::sign_request(&[77; 32], "GET", "/v1/deliveries", NOW, b"");
        let mut request = signed("GET", "/v1/deliveries", b"", NOW);
        request.headers = stranger
            .pairs()
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect();
        assert_eq!(rig.relay.handle(NOW, [0; 32], &request).status, 401);

        // A valid signature outside the window.
        assert_eq!(
            rig.relay
                .handle(
                    NOW,
                    [0; 32],
                    &signed("GET", "/v1/deliveries", b"", NOW - 301_000)
                )
                .status,
            401
        );
        assert_eq!(
            rig.relay
                .handle(
                    NOW,
                    [0; 32],
                    &signed("GET", "/v1/deliveries", b"", NOW + 301_000)
                )
                .status,
            401
        );
        assert_eq!(
            rig.relay
                .handle(
                    NOW,
                    [0; 32],
                    &signed("GET", "/v1/deliveries", b"", NOW - 299_000)
                )
                .status,
            200
        );
    }

    #[test]
    fn a_stranger_cannot_take_over_a_registered_account() {
        let mut rig = Rig::new();
        let body = serde_json::to_vec(&RegisterAccount {
            seal_key: to_hex(&[1; 32]),
        })
        .expect("json");
        let headers = sign::sign_request(&[77; 32], "PUT", "/v1/account", NOW, &body);
        let request = Request {
            method: "PUT".into(),
            target: "/v1/account".into(),
            headers: headers
                .pairs()
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect(),
            body,
            body_len: 0,
        };
        // A different key is a different account, with its own mailbox: it does not see ours.
        let mut other = Relay::new(MemoryStore::new());
        assert_eq!(other.handle(NOW, [0; 32], &request).status, 200);
        // On our mailbox (one account per Durable Object) it is refused.
        assert_eq!(rig.relay.handle(NOW, [0; 32], &request).status, 409);
    }

    #[test]
    fn a_full_mailbox_and_the_account_delete_are_handled() {
        let mut rig = Rig::new();
        // Past the rate cap per minute, spread over minutes so only the mailbox size matters.
        for n in 0..MAX_PENDING {
            let minute = u64::try_from(n / 50).expect("small") * 60_000;
            assert_eq!(rig.post(b"{}", NOW + minute).status, 202, "{n}");
        }
        assert_eq!(rig.post(b"{}", NOW + 11 * 60_000).status, 503);
        assert_eq!(rig.pull(NOW + 11 * 60_000).dropped_total, 1);
        assert_eq!(rig.otd("DELETE", "/v1/account", NOW).status, 204);
        assert_eq!(rig.post(b"{}", NOW).status, 404);
        assert_eq!(rig.otd("GET", "/v1/deliveries", NOW).status, 401);
    }
}
