//! Whose agent drives a device (plan 01a2a1bd): the daemon's table of live device grants.
//!
//! A turn of a thread that may use devices gets one: 256 random bits that name its chat and nothing
//! else. `ot-mcp --devices` and `ot device` show it with each `devices.agent.*` call, and `otd` looks
//! up here which chat asks. Dropping the [`DeviceGrant`], at the turn's end, ends it.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ot_api::DEVICES_GRANT_ENV;
use ot_api::domain::{ChatId, McpField, McpInstanceId, secret_ref};

use crate::secrets::SecretValue;

struct Entry {
    token: SecretValue,
    chat: ChatId,
}

/// What a live grant names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceGrantView {
    /// The MCP instance it was issued for, one per turn.
    pub instance: McpInstanceId,
    pub chat: ChatId,
}

/// The live grants. Clones share one table; it lives only in memory, so a restarted daemon refuses
/// every grant it issued before.
#[derive(Clone, Default)]
pub struct DeviceGrants {
    live: Arc<Mutex<HashMap<McpInstanceId, Entry>>>,
}

impl fmt::Debug for DeviceGrants {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceGrants").finish_non_exhaustive()
    }
}

impl DeviceGrants {
    /// A new grant for a turn of chat `chat`, live until it is dropped.
    ///
    /// # Errors
    /// The system has no randomness to give.
    pub fn issue(&self, chat: ChatId) -> Result<DeviceGrant, getrandom::Error> {
        let mut bytes = [0_u8; 32];
        getrandom::fill(&mut bytes)?;
        let token: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let instance = McpInstanceId::new_v7();
        let entry = Entry {
            token: SecretValue::new(token.clone()),
            chat,
        };
        self.lock().insert(instance, entry);
        Ok(DeviceGrant {
            grants: self.clone(),
            instance,
            token: SecretValue::new(token),
        })
    }

    /// The live grant `token` names; `None` when it names none.
    #[must_use]
    pub fn lookup(&self, token: &str) -> Option<DeviceGrantView> {
        self.lock()
            .iter()
            .find(|(_, entry)| entry.token.expose() == token)
            .map(|(instance, entry)| DeviceGrantView {
                instance: *instance,
                chat: entry.chat,
            })
    }

    /// Whether the grant issued for `instance` is still live.
    #[must_use]
    pub fn is_live(&self, instance: McpInstanceId) -> bool {
        self.lock().contains_key(&instance)
    }

    /// The token saved for an instance under `wanted`, its [`secret_ref`].
    pub(crate) fn token_for(&self, wanted: &str) -> Option<SecretValue> {
        let field = McpField::Env(DEVICES_GRANT_ENV.to_owned());
        self.lock()
            .iter()
            .find(|(instance, _)| secret_ref(**instance, &field) == wanted)
            .map(|(_, entry)| entry.token.clone())
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<McpInstanceId, Entry>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One turn's grant. Dropping it ends it.
#[must_use = "dropping the grant ends the turn's access to devices"]
pub struct DeviceGrant {
    grants: DeviceGrants,
    instance: McpInstanceId,
    token: SecretValue,
}

impl DeviceGrant {
    /// The id of the MCP instance this grant belongs to.
    #[must_use]
    pub fn instance_id(&self) -> McpInstanceId {
        self.instance
    }

    /// What `ot-mcp` and `ot` show `otd`. A secret.
    #[must_use]
    pub fn token(&self) -> &str {
        self.token.expose()
    }
}

impl fmt::Debug for DeviceGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceGrant")
            .field("instance", &self.instance)
            .finish_non_exhaustive()
    }
}

impl Drop for DeviceGrant {
    fn drop(&mut self) {
        self.grants.lock().remove(&self.instance);
    }
}
