//! Wire types for the settings methods (OT plan 4ae66d2c).

use ot_domain::{
    DEFAULT_REPOSITORIES_ROOT, ForgeKind, ProjectId, RepositoryId, ResolvedWorktreeSettings,
    SettingKey, SettingsScope, WorktreeOverrides, WorktreeSettingSources, WorktreeSettings,
};
use serde::{Deserialize, Serialize};

/// A scope's worktree settings as `settings.worktrees.get`, `.set` and `.reset` return them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSettingsState {
    pub scope: SettingsScope,
    /// What this scope itself stores; a `null` field inherits.
    pub stored: WorktreeOverrides,
    /// What applies: for a repository its overrides over its project's over the global row over
    /// the defaults, for a project its own over the global row, for
    /// the global scope the global row over the defaults.
    pub effective: WorktreeSettings,
    /// Where each effective value comes from.
    pub sources: WorktreeSettingSources,
    /// The built-in defaults. The location default is `otd --worktrees` / `OTD_WORKTREES` when
    /// the daemon was started with one, else `~/.openthrottle/worktrees`.
    pub defaults: WorktreeSettings,
    /// The global repositories-location setting (`repositories.location`). It has no
    /// per-project or per-repository override, so every scope's state carries the same global value.
    #[serde(default)]
    pub repositories_location: RepositoriesLocationState,
}

/// What every project and repository stores of its own (`settings.overrides`). One that stores
/// nothing is in neither list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsOverrides {
    pub projects: Vec<ProjectOverrides>,
    pub repositories: Vec<RepositoryOverrides>,
}

/// What one project stores of its own, for the repositories that follow it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectOverrides {
    pub project_id: ProjectId,
    /// The `settings` keys it overrides, in [`SettingKey::ALL`] order.
    pub keys: Vec<SettingKey>,
    /// It stores at least one worktree setting (`settings.worktrees.*`).
    pub worktrees: bool,
}

/// What one repository stores of its own, as `settings.overrides` lists it: the scoped keys it
/// overrides and whether it has its own worktree settings. A repository that stores nothing is
/// not listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryOverrides {
    pub repository_id: RepositoryId,
    /// The `settings` keys it overrides, in [`SettingKey::ALL`] order.
    pub keys: Vec<SettingKey>,
    /// It stores at least one worktree setting (`settings.worktrees.*`).
    pub worktrees: bool,
}

/// The global repositories location: where clones and new projects go.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoriesLocationState {
    /// What is stored; `None` uses the default.
    pub stored: Option<String>,
    /// What applies: the stored value, else the default. `~` is unexpanded.
    pub effective: String,
    /// `~/.openthrottle/repositories`.
    pub default: String,
}

impl RepositoriesLocationState {
    /// The state for a stored value (`None` when unset).
    #[must_use]
    pub fn new(stored: Option<String>) -> Self {
        let default = DEFAULT_REPOSITORIES_ROOT.to_owned();
        Self {
            effective: stored.clone().unwrap_or_else(|| default.clone()),
            stored,
            default,
        }
    }
}

impl Default for RepositoriesLocationState {
    fn default() -> Self {
        Self::new(None)
    }
}

impl WorktreeSettingsState {
    /// The same state with the global repositories location set.
    #[must_use]
    pub fn with_repositories_location(mut self, stored: Option<String>) -> Self {
        self.repositories_location = RepositoriesLocationState::new(stored);
        self
    }

    #[must_use]
    pub fn new(
        scope: SettingsScope,
        stored: WorktreeOverrides,
        resolved: ResolvedWorktreeSettings,
        defaults: WorktreeSettings,
    ) -> Self {
        Self {
            scope,
            stored,
            effective: resolved.settings,
            sources: resolved.sources,
            defaults,
            repositories_location: RepositoriesLocationState::default(),
        }
    }
}

/// One scoped setting as `settings.get`, `.set` and `.clear` return it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingEntry {
    pub scope: SettingsScope,
    pub key: SettingKey,
    /// Whether this scope overrides the key (a row exists, even one equal to the default).
    pub is_set: bool,
    /// The scope's own value when `isSet`, else the key's built-in default.
    pub value: serde_json::Value,
}

/// What `forge.setCredential` takes: a forge login. Write-only: `secret` is saved in the daemon's
/// secret store (the macOS Keychain) and never comes back.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeCredentialUpdate {
    pub kind: ForgeKind,
    /// The forge's host (`bitbucket.org`).
    pub host: String,
    /// Set to give one repository its own credential; omit for the host's.
    #[serde(default)]
    pub repository_id: Option<RepositoryId>,
    /// The account name or email the token belongs to.
    pub username: String,
    /// The API token or app password.
    pub secret: String,
}

impl std::fmt::Debug for ForgeCredentialUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ForgeCredentialUpdate")
            .field("kind", &self.kind)
            .field("host", &self.host)
            .field("repository_id", &self.repository_id)
            .field("username", &self.username)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// What `forge.setCredential` and `forge.clearCredential` report: whether the credential exists
/// now, and a masked hint of its token. Never the secret itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeCredentialStatus {
    pub kind: ForgeKind,
    pub host: String,
    pub repository_id: Option<RepositoryId>,
    pub is_set: bool,
    pub username: Option<String>,
    pub hint: Option<String>,
}
