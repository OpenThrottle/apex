//! Which turn an agent's `ot-mcp` belongs to (plan 01a2c5bb): the daemon's table of live turn grants.
//!
//! Every chat turn whose agent gets the built-in server has one: 256 random bits that name its chat
//! and turn. `ot-mcp` shows it with `request_secret`, so an agent can ask only in its own thread,
//! whatever ids it was told. A loop run has none, which is how `otd` knows nobody is there to ask.
//! Dropping the [`TurnGrant`], at the turn's end, ends it.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ot_api::domain::{ChatId, ChatTurnId};

use crate::secrets::SecretValue;

struct Entry {
    token: SecretValue,
    view: TurnGrantView,
}

/// What a live grant names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnGrantView {
    pub chat: ChatId,
    pub turn: ChatTurnId,
}

/// The live grants. Clones share one table; it lives only in memory, so a restarted daemon refuses
/// every grant it issued before.
#[derive(Clone, Default)]
pub struct TurnGrants {
    live: Arc<Mutex<HashMap<u64, Entry>>>,
    next: Arc<std::sync::atomic::AtomicU64>,
}

impl fmt::Debug for TurnGrants {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnGrants").finish_non_exhaustive()
    }
}

impl TurnGrants {
    /// A new grant for `turn` of `chat`, live until it is dropped.
    ///
    /// # Errors
    /// The system has no randomness to give.
    pub fn issue(&self, chat: ChatId, turn: ChatTurnId) -> Result<TurnGrant, getrandom::Error> {
        let mut bytes = [0_u8; 32];
        getrandom::fill(&mut bytes)?;
        let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let token = SecretValue::new(token);
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let entry = Entry {
            token: token.clone(),
            view: TurnGrantView { chat, turn },
        };
        self.lock().insert(id, entry);
        Ok(TurnGrant {
            grants: self.clone(),
            id,
            token,
        })
    }

    /// The turn the live grant `token` names; `None` when it names none.
    #[must_use]
    pub fn lookup(&self, token: &str) -> Option<TurnGrantView> {
        self.lock()
            .values()
            .find(|entry| entry.token.expose() == token)
            .map(|entry| entry.view)
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<u64, Entry>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One turn's grant. Dropping it ends it.
#[must_use = "dropping the grant ends what the turn's agent may ask for"]
pub struct TurnGrant {
    grants: TurnGrants,
    id: u64,
    token: SecretValue,
}

impl TurnGrant {
    /// What `ot-mcp` shows `otd`. A secret.
    #[must_use]
    pub const fn token(&self) -> &SecretValue {
        &self.token
    }
}

impl fmt::Debug for TurnGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnGrant").finish_non_exhaustive()
    }
}

impl Drop for TurnGrant {
    fn drop(&mut self) {
        self.grants.lock().remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grant_names_its_turn_until_it_is_dropped() -> anyhow::Result<()> {
        let grants = TurnGrants::default();
        let (chat, turn) = (ChatId::new_v7(), ChatTurnId::new_v7());
        let one = grants.issue(chat, turn)?;
        let other = grants.issue(ChatId::new_v7(), ChatTurnId::new_v7())?;
        assert_ne!(one.token(), other.token());
        let token = one.token().expose().to_owned();
        assert_eq!(grants.lookup(&token), Some(TurnGrantView { chat, turn }));
        assert!(!format!("{grants:?} {one:?}").contains(&token));
        drop(one);
        assert_eq!(grants.lookup(&token), None);
        assert!(grants.lookup(other.token().expose()).is_some());
        Ok(())
    }
}
