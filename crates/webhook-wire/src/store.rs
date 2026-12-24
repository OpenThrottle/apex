//! Where a mailbox keeps its state. The Worker implements [`Store`] over a Durable Object's SQLite;
//! [`MemoryStore`] is the in-process one the tests run on.

use std::collections::{BTreeMap, BTreeSet};

use crate::wire::DeliveryStatus;

/// One account's record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// The Ed25519 key every request must be signed with.
    pub sign_key: [u8; 32],
    /// The X25519 key deliveries are sealed to.
    pub seal_key: [u8; 32],
    /// When `otd` last made a request, in milliseconds.
    pub last_seen: u64,
    /// Deliveries that expired before `otd` pulled them.
    pub expired_total: u64,
    /// Requests that could not be recorded.
    pub dropped_total: u64,
}

/// One stored request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivery {
    pub id: u64,
    pub token_hash: String,
    pub received_at: u64,
    pub status: DeliveryStatus,
    pub size: u64,
    /// The sealed request.
    pub sealed: Vec<u8>,
    /// Whether a pull has returned it.
    pub seen: bool,
}

/// What the relay logic needs to remember. Every method is a quick, synchronous read or write: a
/// Durable Object's SQLite storage is.
pub trait Store {
    fn account(&self) -> Option<Account>;
    fn set_account(&mut self, account: Account);
    /// Forget everything: the account, its tokens, deliveries and counters.
    fn wipe(&mut self);

    fn has_token(&self, hash: &str) -> bool;
    fn token_count(&self) -> usize;
    fn add_token(&mut self, hash: &str);
    /// Returns whether it was there.
    fn remove_token(&mut self, hash: &str) -> bool;

    /// Count a request for `hash` in `minute` (the epoch in minutes) and return how many it has had
    /// in that minute, this one included.
    fn count_request(&mut self, hash: &str, minute: u64) -> u32;

    /// A fresh id, larger than every earlier one.
    fn next_id(&mut self) -> u64;
    fn insert(&mut self, delivery: Delivery);
    /// The first `limit` deliveries by id.
    fn list(&self, limit: usize) -> Vec<Delivery>;
    fn mark_seen(&mut self, ids: &[u64]);
    fn remove(&mut self, id: u64) -> bool;
    fn remove_for_token(&mut self, hash: &str);
    /// Delete what was received before `cutoff`; returns how many of them no pull had returned.
    fn expire(&mut self, cutoff: u64) -> u64;
    fn pending_count(&self) -> usize;
    /// Deliveries that are only metadata.
    fn refused_count(&self) -> usize;
}

/// [`Store`] in memory.
#[derive(Debug, Default)]
pub struct MemoryStore {
    account: Option<Account>,
    tokens: BTreeSet<String>,
    rates: BTreeMap<String, (u64, u32)>,
    deliveries: BTreeMap<u64, Delivery>,
    last_id: u64,
}

impl MemoryStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every stored byte of every delivery, for a test to look through.
    #[must_use]
    pub fn raw_bytes(&self) -> Vec<u8> {
        self.deliveries
            .values()
            .flat_map(|d| d.sealed.iter().copied())
            .collect()
    }
}

impl Store for MemoryStore {
    fn account(&self) -> Option<Account> {
        self.account.clone()
    }
    fn set_account(&mut self, account: Account) {
        self.account = Some(account);
    }
    fn wipe(&mut self) {
        let last_id = self.last_id;
        *self = Self::default();
        self.last_id = last_id;
    }
    fn has_token(&self, hash: &str) -> bool {
        self.tokens.contains(hash)
    }
    fn token_count(&self) -> usize {
        self.tokens.len()
    }
    fn add_token(&mut self, hash: &str) {
        self.tokens.insert(hash.to_owned());
    }
    fn remove_token(&mut self, hash: &str) -> bool {
        self.rates.remove(hash);
        self.tokens.remove(hash)
    }
    fn count_request(&mut self, hash: &str, minute: u64) -> u32 {
        let entry = self.rates.entry(hash.to_owned()).or_insert((minute, 0));
        if entry.0 != minute {
            *entry = (minute, 0);
        }
        entry.1 += 1;
        entry.1
    }
    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }
    fn insert(&mut self, delivery: Delivery) {
        self.deliveries.insert(delivery.id, delivery);
    }
    fn list(&self, limit: usize) -> Vec<Delivery> {
        self.deliveries.values().take(limit).cloned().collect()
    }
    fn mark_seen(&mut self, ids: &[u64]) {
        for id in ids {
            if let Some(delivery) = self.deliveries.get_mut(id) {
                delivery.seen = true;
            }
        }
    }
    fn remove(&mut self, id: u64) -> bool {
        self.deliveries.remove(&id).is_some()
    }
    fn remove_for_token(&mut self, hash: &str) {
        self.deliveries.retain(|_, d| d.token_hash != hash);
    }
    fn expire(&mut self, cutoff: u64) -> u64 {
        let mut unseen = 0;
        self.deliveries.retain(|_, d| {
            let keep = d.received_at >= cutoff;
            if !keep && !d.seen {
                unseen += 1;
            }
            keep
        });
        unseen
    }
    fn pending_count(&self) -> usize {
        self.deliveries.len()
    }
    fn refused_count(&self) -> usize {
        self.deliveries
            .values()
            .filter(|d| d.status != DeliveryStatus::Accepted)
            .count()
    }
}
