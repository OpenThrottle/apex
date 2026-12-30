//! The webhook mailbox (plan 01a2a1b8, W3 to W6): a Durable Object per account that holds sealed
//! webhook deliveries until `otd` pulls and acknowledges them.
//!
//! Every decision (the caps, the signature check, expiry, the sealing) is `ot-webhook-wire`'s
//! [`Relay`], tested natively. This file is the Cloudflare glue only: it turns a `worker::Request`
//! into a [`Request`], keeps [`Store`] in the object's SQLite database, and runs the long poll.
//!
//! One object per account is what keeps the relay free of any index: a token is
//! `<account>.<secret>`, so the Worker names the object from the token itself. The relay holds no
//! secret and cannot read a payload: it keeps a token's sha256 and what it sealed to `otd`'s key.

use std::cell::RefCell;
use std::time::Duration;

use futures_util::StreamExt as _;

use ot_relay_wire::{account_id, from_hex, to_hex};
use ot_webhook_wire::store::{Account, Delivery};
use ot_webhook_wire::{DeliveryStatus, Relay, Request as Wire, Store, sign, token_account};
use worker::*;

const HOUR_MS: u64 = 60 * 60 * 1000;

fn now() -> u64 {
    Date::now().as_millis()
}

/// Which account's object a request belongs to, without reading its body: the token's, or the
/// signing key's. `None` is a request no object could answer.
pub fn account_of(path: &str, headers: &Headers) -> Option<String> {
    if let Some(token) = path.strip_prefix("/h/") {
        return token_account(token).map(str::to_owned);
    }
    let key = from_hex(&headers.get(sign::KEY_HEADER).ok()??)?;
    (key.len() == 32).then(|| account_id(&key))
}

/// [`Store`] over the object's SQLite database.
struct SqlStore {
    sql: SqlStorage,
}

impl SqlStore {
    fn new(sql: SqlStorage) -> Self {
        for statement in [
            "CREATE TABLE IF NOT EXISTS account (id INTEGER PRIMARY KEY CHECK (id = 1), sign_key TEXT NOT NULL, seal_key TEXT NOT NULL, last_seen INTEGER NOT NULL, expired_total INTEGER NOT NULL, dropped_total INTEGER NOT NULL)",
            "CREATE TABLE IF NOT EXISTS tokens (hash TEXT PRIMARY KEY)",
            "CREATE TABLE IF NOT EXISTS rates (hash TEXT PRIMARY KEY, minute INTEGER NOT NULL, n INTEGER NOT NULL)",
            "CREATE TABLE IF NOT EXISTS deliveries (id INTEGER PRIMARY KEY AUTOINCREMENT, token_hash TEXT NOT NULL, received_at INTEGER NOT NULL, status TEXT NOT NULL, size INTEGER NOT NULL, sealed TEXT NOT NULL, seen INTEGER NOT NULL DEFAULT 0)",
        ] {
            let _ = sql.exec(statement, None);
        }
        Self { sql }
    }

    fn rows<T: serde::de::DeserializeOwned>(&self, query: &str, args: Vec<SqlStorageValue>) -> Vec<T> {
        self.sql
            .exec(query, Some(args))
            .and_then(|cursor| cursor.to_array::<T>())
            .unwrap_or_default()
    }

    fn run(&self, query: &str, args: Vec<SqlStorageValue>) {
        let _ = self.sql.exec(query, Some(args));
    }

    fn count(&self, query: &str) -> usize {
        #[derive(serde::Deserialize)]
        struct Row {
            n: usize,
        }
        self.rows::<Row>(query, Vec::new()).first().map_or(0, |row| row.n)
    }
}

fn int(value: u64) -> SqlStorageValue {
    SqlStorageValue::Integer(i64::try_from(value).unwrap_or(i64::MAX))
}

fn key32(text: &str) -> Option<[u8; 32]> {
    from_hex(text)?.try_into().ok()
}

impl Store for SqlStore {
    fn account(&self) -> Option<Account> {
        #[derive(serde::Deserialize)]
        struct Row {
            sign_key: String,
            seal_key: String,
            last_seen: u64,
            expired_total: u64,
            dropped_total: u64,
        }
        let row = self
            .rows::<Row>("SELECT sign_key, seal_key, last_seen, expired_total, dropped_total FROM account WHERE id = 1", Vec::new())
            .into_iter()
            .next()?;
        Some(Account {
            sign_key: key32(&row.sign_key)?,
            seal_key: key32(&row.seal_key)?,
            last_seen: row.last_seen,
            expired_total: row.expired_total,
            dropped_total: row.dropped_total,
        })
    }

    fn set_account(&mut self, account: Account) {
        self.run(
            "INSERT OR REPLACE INTO account (id, sign_key, seal_key, last_seen, expired_total, dropped_total) VALUES (1, ?, ?, ?, ?, ?)",
            vec![
                to_hex(&account.sign_key).into(),
                to_hex(&account.seal_key).into(),
                int(account.last_seen),
                int(account.expired_total),
                int(account.dropped_total),
            ],
        );
    }

    fn wipe(&mut self) {
        // The delivery ids keep counting (AUTOINCREMENT), so an acknowledgement of an old id can
        // never delete a new delivery.
        for table in ["account", "tokens", "rates", "deliveries"] {
            self.run(&format!("DELETE FROM {table}"), Vec::new());
        }
    }

    fn has_token(&self, hash: &str) -> bool {
        !self
            .rows::<serde_json::Value>("SELECT hash FROM tokens WHERE hash = ?", vec![hash.into()])
            .is_empty()
    }

    fn token_count(&self) -> usize {
        self.count("SELECT COUNT(*) AS n FROM tokens")
    }

    fn add_token(&mut self, hash: &str) {
        self.run("INSERT OR IGNORE INTO tokens (hash) VALUES (?)", vec![hash.into()]);
    }

    fn remove_token(&mut self, hash: &str) -> bool {
        let had = self.has_token(hash);
        self.run("DELETE FROM tokens WHERE hash = ?", vec![hash.into()]);
        self.run("DELETE FROM rates WHERE hash = ?", vec![hash.into()]);
        had
    }

    fn count_request(&mut self, hash: &str, minute: u64) -> u32 {
        #[derive(serde::Deserialize)]
        struct Row {
            minute: u64,
            n: u32,
        }
        let seen = self
            .rows::<Row>("SELECT minute, n FROM rates WHERE hash = ?", vec![hash.into()])
            .into_iter()
            .next();
        let n = match seen {
            Some(row) if row.minute == minute => row.n + 1,
            _ => 1,
        };
        self.run(
            "INSERT OR REPLACE INTO rates (hash, minute, n) VALUES (?, ?, ?)",
            vec![hash.into(), int(minute), int(u64::from(n))],
        );
        n
    }

    fn next_id(&mut self) -> u64 {
        // The row is written by `insert`, which takes the id this reserves from the sequence.
        #[derive(serde::Deserialize)]
        struct Row {
            seq: u64,
        }
        let last = self
            .rows::<Row>("SELECT seq FROM sqlite_sequence WHERE name = 'deliveries'", Vec::new())
            .first()
            .map_or(0, |row| row.seq);
        last + 1
    }

    fn insert(&mut self, delivery: Delivery) {
        let status = match delivery.status {
            DeliveryStatus::Accepted => "accepted",
            DeliveryStatus::TooLarge => "tooLarge",
            DeliveryStatus::RateLimited => "rateLimited",
        };
        // Base64 text: a blob would not survive the JavaScript round trip as plain serde bytes.
        let sealed = base64_encode(&delivery.sealed);
        self.run(
            "INSERT INTO deliveries (id, token_hash, received_at, status, size, sealed, seen) VALUES (?, ?, ?, ?, ?, ?, 0)",
            vec![
                int(delivery.id),
                delivery.token_hash.into(),
                int(delivery.received_at),
                status.into(),
                int(delivery.size),
                sealed.into(),
            ],
        );
    }

    fn list(&self, limit: usize) -> Vec<Delivery> {
        #[derive(serde::Deserialize)]
        struct Row {
            id: u64,
            token_hash: String,
            received_at: u64,
            status: String,
            size: u64,
            sealed: String,
            seen: u64,
        }
        self.rows::<Row>(
            "SELECT id, token_hash, received_at, status, size, sealed, seen FROM deliveries ORDER BY id LIMIT ?",
            vec![int(limit as u64)],
        )
        .into_iter()
        .filter_map(|row| {
            Some(Delivery {
                id: row.id,
                token_hash: row.token_hash,
                received_at: row.received_at,
                status: match row.status.as_str() {
                    "tooLarge" => DeliveryStatus::TooLarge,
                    "rateLimited" => DeliveryStatus::RateLimited,
                    _ => DeliveryStatus::Accepted,
                },
                size: row.size,
                sealed: base64_decode(&row.sealed)?,
                seen: row.seen != 0,
            })
        })
        .collect()
    }

    fn mark_seen(&mut self, ids: &[u64]) {
        for id in ids {
            self.run("UPDATE deliveries SET seen = 1 WHERE id = ?", vec![int(*id)]);
        }
    }

    fn remove(&mut self, id: u64) -> bool {
        let had = self.count(&format!("SELECT COUNT(*) AS n FROM deliveries WHERE id = {id}")) > 0;
        self.run("DELETE FROM deliveries WHERE id = ?", vec![int(id)]);
        had
    }

    fn remove_for_token(&mut self, hash: &str) {
        self.run("DELETE FROM deliveries WHERE token_hash = ?", vec![hash.into()]);
    }

    fn expire(&mut self, cutoff: u64) -> u64 {
        let unseen = self.count(&format!(
            "SELECT COUNT(*) AS n FROM deliveries WHERE received_at < {cutoff} AND seen = 0"
        )) as u64;
        self.run("DELETE FROM deliveries WHERE received_at < ?", vec![int(cutoff)]);
        unseen
    }

    fn pending_count(&self) -> usize {
        self.count("SELECT COUNT(*) AS n FROM deliveries")
    }

    fn refused_count(&self) -> usize {
        self.count("SELECT COUNT(*) AS n FROM deliveries WHERE status != 'accepted'")
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

#[durable_object]
pub struct Mailbox {
    state: State,
    relay: RefCell<Relay<SqlStore>>,
}

impl DurableObject for Mailbox {
    fn new(state: State, _env: Env) -> Self {
        let store = SqlStore::new(state.storage().sql());
        Self { state, relay: RefCell::new(Relay::new(store)) }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        let url = req.url()?;
        let target = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_owned(),
        };
        let headers: Vec<(String, String)> = req.headers().entries().collect();
        let declared = req
            .headers()
            .get("content-length")?
            .and_then(|length| length.parse::<u64>().ok())
            .unwrap_or(0);
        // A body over the cap is never kept: the relay records it as metadata. It is still read and
        // thrown away, or answering with it unread can cut the sender off before the 413 arrives.
        let body = if declared > ot_webhook_wire::MAX_BODY {
            let mut stream = req.stream()?;
            while let Some(chunk) = stream.next().await {
                chunk?;
            }
            Vec::new()
        } else {
            req.bytes().await?
        };
        let wire = Wire {
            method: req.method().to_string(),
            target,
            headers,
            body,
            body_len: declared,
        };
        let started = now();
        let registering = wire.target == "/v1/account";
        let response = loop {
            let mut entropy = [0u8; 32];
            getrandom::fill(&mut entropy).map_err(|e| Error::RustError(e.to_string()))?;
            let response = self.relay.borrow_mut().handle(now(), entropy, &wire);
            match response.retry_for_ms {
                Some(window) if now().saturating_sub(started) < window => {
                    Delay::from(Duration::from_millis(500)).await;
                }
                _ => break response,
            }
        };
        if registering && response.status == 200 {
            self.state.storage().set_alarm((now() + HOUR_MS) as i64).await?;
        }
        let mut out = Response::from_bytes(response.body)?.with_status(response.status);
        out.headers_mut().set("content-type", "application/json")?;
        Ok(out)
    }

    /// The hourly sweep: expire old deliveries and forget an account `otd` has not visited in 30 days.
    async fn alarm(&self) -> Result<Response> {
        let next = self.relay.borrow_mut().housekeeping(now());
        if let Some(at) = next {
            self.state.storage().set_alarm(at as i64).await?;
        }
        Response::ok("ok")
    }
}
