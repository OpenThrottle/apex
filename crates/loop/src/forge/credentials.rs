//! Forge logins kept in the daemon's secret store, for forges that have no CLI to hold one.
//!
//! A credential is one secret per forge host, filed under `forge/<kind>/<host>`, and a repository
//! may override it with `forge/<kind>/<host>/repo/<repositoryId>`; [`read`] looks at the
//! repository's first, then the host's. The secret is a small JSON object (`username` and
//! `token`) so the pair is saved and deleted as one Keychain item. The database keeps nothing:
//! whether a credential exists is asked of the store, and a masked hint is returned only when it
//! is saved.

use ot_agents::secrets::{self, SecretError, SecretStore, SecretValue};
use ot_store::domain::{ForgeKind, RepositoryId};
use serde::{Deserialize, Serialize};

/// A username and the API token or app password that goes with it. Never printed.
#[derive(Clone, Deserialize, Serialize)]
pub struct ForgeCredential {
    pub username: String,
    pub token: String,
}

impl std::fmt::Debug for ForgeCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ForgeCredential(<redacted>)")
    }
}

impl ForgeCredential {
    /// The secret-store value for this credential.
    ///
    /// # Errors
    /// Never in practice: the two strings always serialize.
    pub fn to_secret(&self) -> Result<SecretValue, SecretError> {
        serde_json::to_string(self)
            .map(SecretValue::new)
            .map_err(|err| SecretError::Store(err.to_string()))
    }

    fn from_secret(value: &SecretValue) -> Option<Self> {
        serde_json::from_str(value.expose()).ok()
    }
}

/// The secret-store ref of a credential: the host's, or a repository's own.
#[must_use]
pub fn credential_ref(kind: ForgeKind, host: &str, repository: Option<RepositoryId>) -> String {
    let host = host.trim().to_lowercase();
    match repository {
        Some(id) => format!("forge/{}/{host}/repo/{id}", kind.as_str()),
        None => format!("forge/{}/{host}", kind.as_str()),
    }
}

/// The credential saved under exactly this ref; `None` when there is none (or it is unreadable
/// as one, which is the same to a caller: nothing to sign in with).
///
/// # Errors
/// The store's own failure (a locked Keychain).
fn read_exact(
    store: &dyn SecretStore,
    kind: ForgeKind,
    host: &str,
    repository: Option<RepositoryId>,
) -> Result<Option<ForgeCredential>, SecretError> {
    Ok(store
        .get(&credential_ref(kind, host, repository))?
        .and_then(|value| ForgeCredential::from_secret(&value)))
}

/// The credential saved under exactly this ref, for showing it or asking whether there is one: a
/// token that is a 1Password reference is given as the reference, and 1Password is not asked.
///
/// # Errors
/// The store's own failure (a locked Keychain).
pub fn saved_exact(
    store: &dyn SecretStore,
    kind: ForgeKind,
    host: &str,
    repository: Option<RepositoryId>,
) -> Result<Option<ForgeCredential>, SecretError> {
    Ok(
        secrets::saved(store, &credential_ref(kind, host, repository))?
            .and_then(|value| ForgeCredential::from_secret(&value)),
    )
}

/// [`saved_exact`] for the credential a repository uses: its own override, else the host's.
///
/// # Errors
/// The store's own failure (a locked Keychain).
pub fn saved(
    store: &dyn SecretStore,
    kind: ForgeKind,
    host: &str,
    repository: Option<RepositoryId>,
) -> Result<Option<ForgeCredential>, SecretError> {
    if repository.is_some()
        && let Some(own) = saved_exact(store, kind, host, repository)?
    {
        return Ok(Some(own));
    }
    saved_exact(store, kind, host, None)
}

/// The credential a repository uses: its own override, else the host's.
///
/// # Errors
/// The store's own failure (a locked Keychain), or why a 1Password reference could not be read.
/// Blocks meanwhile: call it through [`secrets::blocking`].
pub fn read(
    store: &dyn SecretStore,
    kind: ForgeKind,
    host: &str,
    repository: Option<RepositoryId>,
) -> Result<Option<ForgeCredential>, SecretError> {
    if repository.is_some()
        && let Some(own) = read_exact(store, kind, host, repository)?
    {
        return Ok(Some(own));
    }
    read_exact(store, kind, host, None)
}
