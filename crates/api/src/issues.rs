//! Wire types for `issues.*`: a repository's issue tracker, its binding and its logins (OT plan
//! 01a2344c).

use ot_domain::{IssueSummary, IssueTrackerKind, RepositoryId, SettingsScope};
use serde::{Deserialize, Serialize};

use crate::Resolved;

/// A tracker login to save: Linear's API key, or Jira's email and API token for a site.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueCredentialUpdate {
    /// `linear` or `jira`; a forge's tracker signs in with its CLI and takes none.
    pub kind: IssueTrackerKind,
    /// Jira's site (`acme.atlassian.net`); ignored for Linear.
    #[serde(default)]
    pub site: Option<String>,
    /// Set to give one repository its own login; omit for the account's (or site's).
    #[serde(default)]
    pub repository_id: Option<RepositoryId>,
    /// The account the token belongs to: Jira's email. Linear takes none.
    #[serde(default)]
    pub username: Option<String>,
    /// The API key or token.
    pub secret: String,
}

impl std::fmt::Debug for IssueCredentialUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssueCredentialUpdate")
            .field("kind", &self.kind)
            .field("site", &self.site)
            .field("repository_id", &self.repository_id)
            .field("username", &self.username)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// Whether a tracker login is saved. Never carries the secret: only a masked hint of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueCredentialStatus {
    pub kind: IssueTrackerKind,
    #[serde(default)]
    pub site: Option<String>,
    #[serde(default)]
    pub repository_id: Option<RepositoryId>,
    pub is_set: bool,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub hint: Option<String>,
}

/// What `issues.status` returns: the issue settings resolved for a scope, and what the
/// repository's issues resolve to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuesStatus {
    pub scope: SettingsScope,
    /// `issues.tracker`: `None` follows the repository's forge.
    pub tracker: Resolved<Option<IssueTrackerKind>>,
    /// The tracker the repository's issues come from (repository scope only).
    #[serde(default)]
    pub resolved_kind: Option<IssueTrackerKind>,
    /// Why the repository's issues cannot be read, when they cannot; `None` when all is well or
    /// at All repositories scope.
    #[serde(default)]
    pub reason: Option<String>,
    /// `issues.linear.team`.
    pub linear_team: Resolved<Option<String>>,
    /// The Linear API key the scope uses.
    pub linear_credential: IssueCredentialStatus,
    /// `issues.jira.site`.
    pub jira_site: Resolved<Option<String>>,
    /// `issues.jira.project`.
    pub jira_project: Resolved<Option<String>>,
    /// The Jira login for the resolved site; `None` while no site is set.
    #[serde(default)]
    pub jira_credential: Option<IssueCredentialStatus>,
}

/// What `issues.list` returns: the tracker that answered, and the issues it listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueList {
    pub tracker: IssueTrackerKind,
    pub issues: Vec<IssueSummary>,
}
