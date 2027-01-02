//! A run's own browser site list (plan 01a2631d), held by the daemon, and whose agent a browser
//! server is (plan 01a27bad).
//!
//! [`BrowserGrants`] is the daemon's table of live grants: a random token it issued, the chat or
//! run its `ot-mcp --browser` serves (the owner its tabs are reported under), and for a run the
//! sites that token may open. A thread's grant has no site list of its own: only the global one
//! holds it. The run's `ot-mcp --browser` gets only the token, as a secret in its
//! environment, and `otd` looks the sites up each time it is shown one. The token carries no list,
//! so changing it cannot widen anything: another string matches no grant and is refused, and
//! another run's token is 256 random bits this run is never given. Dropping the [`BrowserGrant`]
//! ends it.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ot_api::domain::{ChatId, McpField, McpInstanceId, RunId, secret_ref};
use ot_api::{BROWSER_GRANT_ENV, BrowserAgentOwner};

use crate::device_grant::DeviceGrants;
use crate::secrets::{SecretError, SecretStatus, SecretStore, SecretValue};

struct Entry {
    token: SecretValue,
    owner: BrowserAgentOwner,
    /// A run's sites; `None` for a thread's grant.
    sites: Option<Vec<String>>,
}

/// What a live grant is: the instance it was issued for, whose agent holds it and, for a run, the
/// sites it may open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantView {
    pub instance: McpInstanceId,
    pub owner: BrowserAgentOwner,
    /// A run's own sites (empty allows none); `None` for a thread's grant.
    pub sites: Option<Vec<String>>,
}

/// The live grants. Clones share one table; it lives only in memory, so a restarted daemon refuses
/// every grant it issued before.
#[derive(Clone, Default)]
pub struct BrowserGrants {
    live: Arc<Mutex<HashMap<McpInstanceId, Entry>>>,
}

impl fmt::Debug for BrowserGrants {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserGrants").finish_non_exhaustive()
    }
}

impl BrowserGrants {
    /// A new grant for run `run`'s browser, which may open `sites` (and their subdomains), live
    /// until it is dropped. An empty list allows no site.
    ///
    /// # Errors
    /// The system has no randomness to give.
    pub fn issue(&self, run: RunId, sites: Vec<String>) -> Result<BrowserGrant, getrandom::Error> {
        self.issue_as(BrowserAgentOwner::Run(run), Some(sites))
    }

    /// A new grant for a turn of chat `chat`: it names the chat the browser server's tabs are
    /// reported under and allows what a thread's browser may open (the global list only).
    ///
    /// # Errors
    /// The system has no randomness to give.
    pub fn issue_for_chat(&self, chat: ChatId) -> Result<BrowserGrant, getrandom::Error> {
        self.issue_as(BrowserAgentOwner::Chat(chat), None)
    }

    fn issue_as(
        &self,
        owner: BrowserAgentOwner,
        sites: Option<Vec<String>>,
    ) -> Result<BrowserGrant, getrandom::Error> {
        let mut bytes = [0_u8; 32];
        getrandom::fill(&mut bytes)?;
        let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let instance = McpInstanceId::new_v7();
        self.lock().insert(
            instance,
            Entry {
                token: SecretValue::new(token.clone()),
                owner,
                sites,
            },
        );
        Ok(BrowserGrant {
            grants: self.clone(),
            instance,
            owner,
            token: SecretValue::new(token),
        })
    }

    /// The live grant `token` names; `None` when it names none.
    #[must_use]
    pub fn lookup(&self, token: &str) -> Option<GrantView> {
        self.lock()
            .iter()
            .find(|(_, entry)| entry.token.expose() == token)
            .map(|(instance, entry)| GrantView {
                instance: *instance,
                owner: entry.owner,
                sites: entry.sites.clone(),
            })
    }

    /// The run sites of the live grant `token` names: `Some(None)` for a thread's grant, `None`
    /// when it names none.
    #[must_use]
    pub fn sites(&self, token: &str) -> Option<Option<Vec<String>>> {
        self.lookup(token).map(|grant| grant.sites)
    }

    /// Whether the grant issued for `instance` is still live.
    #[must_use]
    pub fn is_live(&self, instance: McpInstanceId) -> bool {
        self.lock().contains_key(&instance)
    }

    /// The token saved for an instance under `wanted`, its [`secret_ref`].
    fn token_for(&self, wanted: &str) -> Option<SecretValue> {
        let field = McpField::Env(BROWSER_GRANT_ENV.to_owned());
        self.lock()
            .iter()
            .find(|(instance, _)| secret_ref(**instance, &field) == wanted)
            .map(|(_, entry)| entry.token.clone())
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<McpInstanceId, Entry>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One run's grant. Hold it for as long as the run may use the browser: dropping it ends it, after
/// which `otd` refuses the instance and its `ot-mcp` closes its tabs.
#[must_use = "dropping the grant ends the run's browser access"]
pub struct BrowserGrant {
    grants: BrowserGrants,
    instance: McpInstanceId,
    owner: BrowserAgentOwner,
    token: SecretValue,
}

impl BrowserGrant {
    /// The id of the MCP instance this grant belongs to.
    #[must_use]
    pub fn instance_id(&self) -> McpInstanceId {
        self.instance
    }

    /// Whose agent holds it.
    #[must_use]
    pub fn owner(&self) -> BrowserAgentOwner {
        self.owner
    }

    /// What `ot-mcp` shows `otd`. A secret.
    #[must_use]
    pub fn token(&self) -> &str {
        self.token.expose()
    }
}

impl fmt::Debug for BrowserGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserGrant")
            .field("instance", &self.instance)
            .finish_non_exhaustive()
    }
}

impl Drop for BrowserGrant {
    fn drop(&mut self) {
        self.grants.lock().remove(&self.instance);
    }
}

/// `inner`, plus the tokens of the live grants, so a grant reaches its server the way any secret
/// does: in the child's environment, never in argv or a config file.
#[derive(Debug)]
pub(crate) struct GrantSecrets<'a> {
    pub(crate) grants: &'a BrowserGrants,
    pub(crate) devices: &'a DeviceGrants,
    pub(crate) inner: &'a dyn SecretStore,
}

impl SecretStore for GrantSecrets<'_> {
    fn put(&self, secret_ref: &str, value: &SecretValue) -> Result<(), SecretError> {
        self.inner.put(secret_ref, value)
    }

    fn get(&self, secret_ref: &str) -> Result<Option<SecretValue>, SecretError> {
        let token = self.grants.token_for(secret_ref);
        match token.or_else(|| self.devices.token_for(secret_ref)) {
            Some(token) => Ok(Some(token)),
            None => self.inner.get(secret_ref),
        }
    }

    fn status(&self, secret_ref: &str) -> Result<SecretStatus, SecretError> {
        let token = self.grants.token_for(secret_ref);
        match token.or_else(|| self.devices.token_for(secret_ref)) {
            Some(_) => Ok(SecretStatus::Value),
            None => self.inner.status(secret_ref),
        }
    }

    fn delete(&self, secret_ref: &str) -> Result<(), SecretError> {
        self.inner.delete(secret_ref)
    }

    fn name(&self) -> &'static str {
        self.inner.name()
    }

    fn check(&self) -> Result<(), SecretError> {
        self.inner.check()
    }
}
