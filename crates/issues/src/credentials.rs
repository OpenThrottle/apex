//! Tracker logins kept in the daemon's secret store (the macOS Keychain), never in SQLite
//! (ADR-01).
//!
//! Linear has one API key per account, filed under `issues/linear`; Jira one email and API token
//! per site, under `issues/jira/<site>`. A repository may override either with its own, filed
//! under the same ref plus `/repo/<repositoryId>`. [`read`] looks at the repository's first.

use ot_agents::secrets::{self, SecretError, SecretStore, SecretValue};
use ot_store::domain::{IssueTrackerKind, RepositoryId};
use serde::{Deserialize, Serialize};

/// An API token, and the account it belongs to where the service needs one (Jira's email).
/// Never printed.
#[derive(Clone, Deserialize, Serialize)]
pub struct TrackerCredential {
    #[serde(default)]
    pub username: String,
    pub token: String,
}

impl std::fmt::Debug for TrackerCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TrackerCredential(<redacted>)")
    }
}

impl TrackerCredential {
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

/// The secret-store ref of a tracker credential. `site` is Jira's (`acme.atlassian.net`) and is
/// ignored for Linear. Only the API-backed trackers keep one: a forge's tracker signs in with
/// its CLI.
#[must_use]
pub fn credential_ref(
    kind: IssueTrackerKind,
    site: &str,
    repository: Option<RepositoryId>,
) -> Option<String> {
    let base = match kind {
        IssueTrackerKind::Linear => "issues/linear".to_owned(),
        IssueTrackerKind::Jira => format!("issues/jira/{}", site.trim().to_lowercase()),
        _ => return None,
    };
    Some(match repository {
        Some(id) => format!("{base}/repo/{id}"),
        None => base,
    })
}

/// The credential saved under exactly this ref; `None` when there is none.
///
/// # Errors
/// The store's own failure (a locked Keychain).
fn read_exact(
    store: &dyn SecretStore,
    kind: IssueTrackerKind,
    site: &str,
    repository: Option<RepositoryId>,
) -> Result<Option<TrackerCredential>, SecretError> {
    let Some(reference) = credential_ref(kind, site, repository) else {
        return Ok(None);
    };
    Ok(store
        .get(&reference)?
        .and_then(|value| TrackerCredential::from_secret(&value)))
}

/// The credential saved under exactly this ref, for showing it or asking whether there is one: a
/// token that is a 1Password reference is given as the reference, and 1Password is not asked.
///
/// # Errors
/// The store's own failure (a locked Keychain).
pub fn saved_exact(
    store: &dyn SecretStore,
    kind: IssueTrackerKind,
    site: &str,
    repository: Option<RepositoryId>,
) -> Result<Option<TrackerCredential>, SecretError> {
    let Some(reference) = credential_ref(kind, site, repository) else {
        return Ok(None);
    };
    Ok(secrets::saved(store, &reference)?.and_then(|value| TrackerCredential::from_secret(&value)))
}

/// [`saved_exact`] for the credential a repository uses: its own override, else the account's (or site's).
///
/// # Errors
/// The store's own failure (a locked Keychain).
pub fn saved(
    store: &dyn SecretStore,
    kind: IssueTrackerKind,
    site: &str,
    repository: Option<RepositoryId>,
) -> Result<Option<TrackerCredential>, SecretError> {
    if repository.is_some()
        && let Some(own) = saved_exact(store, kind, site, repository)?
    {
        return Ok(Some(own));
    }
    saved_exact(store, kind, site, None)
}

/// The credential a repository uses: its own override, else the account's (or site's).
///
/// # Errors
/// The store's own failure (a locked Keychain), or why a 1Password reference could not be read.
/// Blocks meanwhile: call it through [`secrets::blocking`].
pub fn read(
    store: &dyn SecretStore,
    kind: IssueTrackerKind,
    site: &str,
    repository: Option<RepositoryId>,
) -> Result<Option<TrackerCredential>, SecretError> {
    if repository.is_some()
        && let Some(own) = read_exact(store, kind, site, repository)?
    {
        return Ok(Some(own));
    }
    read_exact(store, kind, site, None)
}

#[cfg(test)]
mod tests {
    use ot_agents::secrets::MemorySecretStore;

    use super::*;

    #[test]
    fn refs_and_override_order() -> Result<(), SecretError> {
        let repo = RepositoryId::new_v7();
        assert_eq!(
            credential_ref(IssueTrackerKind::Linear, "", None).as_deref(),
            Some("issues/linear")
        );
        assert_eq!(
            credential_ref(IssueTrackerKind::Jira, " Acme.Atlassian.net ", None).as_deref(),
            Some("issues/jira/acme.atlassian.net")
        );
        assert_eq!(
            credential_ref(IssueTrackerKind::Linear, "", Some(repo)),
            Some(format!("issues/linear/repo/{repo}"))
        );
        assert_eq!(credential_ref(IssueTrackerKind::GitHub, "", None), None);

        let store = MemorySecretStore::new();
        let account = TrackerCredential {
            username: String::new(),
            token: "lin_api_account".to_owned(),
        };
        store.put("issues/linear", &account.to_secret()?)?;
        let found = read(&store, IssueTrackerKind::Linear, "", Some(repo))?;
        assert_eq!(found.map(|c| c.token).as_deref(), Some("lin_api_account"));
        let own = TrackerCredential {
            username: String::new(),
            token: "lin_api_repo".to_owned(),
        };
        store.put(&format!("issues/linear/repo/{repo}"), &own.to_secret()?)?;
        let found = read(&store, IssueTrackerKind::Linear, "", Some(repo))?;
        assert_eq!(found.map(|c| c.token).as_deref(), Some("lin_api_repo"));
        assert_eq!(format!("{own:?}"), "TrackerCredential(<redacted>)");
        Ok(())
    }
}
