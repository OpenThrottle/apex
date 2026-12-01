//! Wire types for the settings methods (OT plan 4ae66d2c).

use ot_domain::{
    ResolvedWorktreeSettings, SettingsScope, WorktreeOverrides, WorktreeSettingSources,
    WorktreeSettings,
};
use serde::{Deserialize, Serialize};

/// A scope's worktree settings as `settings.worktrees.get`, `.set` and `.reset` return them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSettingsState {
    pub scope: SettingsScope,
    /// What this scope itself stores; a `null` field inherits.
    pub stored: WorktreeOverrides,
    /// What applies: for a repository its overrides over the global row over the defaults, for
    /// the global scope the global row over the defaults.
    pub effective: WorktreeSettings,
    /// Where each effective value comes from.
    pub sources: WorktreeSettingSources,
    /// The built-in defaults. The location default is `otd --worktrees` / `OTD_WORKTREES` when
    /// the daemon was started with one, else `~/.openthrottle/worktrees`.
    pub defaults: WorktreeSettings,
}

impl WorktreeSettingsState {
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
        }
    }
}
