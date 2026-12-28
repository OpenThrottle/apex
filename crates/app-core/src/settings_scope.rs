//! The scope bar of the per-repository Settings pages (Worktrees, Source control, Issues): which
//! repositories have settings of their own on a page, and the status line that says so ("The
//! defaults · 2 repositories have their own").

use std::collections::BTreeSet;

use ot_client::RepositoryOverrides;
use ot_client::domain::{RepositoryId, SettingKey, SettingsScope};

/// "Settings for", before the repository picker.
pub(crate) const SCOPE_LABEL: &str = "Settings for";
/// The scope bar's reset button.
pub(crate) const RESET_TO_DEFAULTS: &str = "Reset to defaults";

/// A Settings page with per-repository overrides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScopedPage {
    Worktrees,
    SourceControl,
    Issues,
    Permissions,
}

impl ScopedPage {
    /// Whether `key` is set on this page. Worktree settings are not `SettingKey`s.
    pub(crate) fn has_key(self, key: SettingKey) -> bool {
        let page = match key {
            SettingKey::ForgeGithubEnabled
            | SettingKey::ForgeGitlabEnabled
            | SettingKey::ForgeBitbucketEnabled
            | SettingKey::ForgeForgejoEnabled
            | SettingKey::ForgeAzureDevOpsEnabled
            | SettingKey::ForgeHostMappings
            | SettingKey::ForgeKind
            | SettingKey::SourceControlRemote
            | SettingKey::SourceControlDraft
            | SettingKey::SourceControlBaseBranch => Some(Self::SourceControl),
            SettingKey::IssuesTracker
            | SettingKey::IssuesLinearTeam
            | SettingKey::IssuesJiraSite
            | SettingKey::IssuesJiraProject => Some(Self::Issues),
            SettingKey::ChatDefaultAccess => Some(Self::Permissions),
            // Global only: no repository can have its own.
            SettingKey::RepositoriesLocation
            | SettingKey::BrowserLocation
            | SettingKey::BrowserAllowedSites
            | SettingKey::BrowserPageZoom
            | SettingKey::BrowserPageColorScheme
            | SettingKey::BrowserNewWindowTarget
            | SettingKey::BrowserSearchEngine
            | SettingKey::BrowserOpenedLinkTarget
            | SettingKey::BrowserAgentTabsFloat
            | SettingKey::BrowserRecordingFrameRate
            | SettingKey::BrowserRecordingShowInput
            | SettingKey::DevicesAgentsAllowed
            | SettingKey::DevicesSimlockEnabled
            | SettingKey::AttachmentsLocation
            | SettingKey::TerminalShell
            | SettingKey::TerminalShellArgs
            | SettingKey::LoopsMaxConcurrent
            | SettingKey::ChatAutoResume
            | SettingKey::ChatContinueAfterRestart
            | SettingKey::UpdatesTrack
            | SettingKey::UpdatesCheckAutomatically
            | SettingKey::AppWelcomeDone
            | SettingKey::HostNoticeThresholds
            | SettingKey::AgentsNiceness
            | SettingKey::EnvironmentName => None,
            // Edited in the repository's own Hosts card.
            SettingKey::ProjectHostWeights => None,
        };
        page == Some(self)
    }

    /// The repositories that store something of their own on this page.
    pub(crate) fn overriding(self, overrides: &[RepositoryOverrides]) -> BTreeSet<RepositoryId> {
        overrides
            .iter()
            .filter(|o| match self {
                Self::Worktrees => o.worktrees,
                Self::SourceControl | Self::Issues | Self::Permissions => {
                    o.keys.iter().any(|&k| self.has_key(k))
                }
            })
            .map(|o| o.repository_id)
            .collect()
    }
}

/// The scope bar's status line. `own` is whether the shown repository stores something on the
/// page (ignored at All repositories); `overriding` is every repository that does, none until
/// the list has arrived.
pub(crate) fn scope_status(
    scope: SettingsScope,
    own: bool,
    overriding: Option<&BTreeSet<RepositoryId>>,
) -> String {
    let mut overriding = overriding.cloned();
    // The shown repository's own state is known before the refreshed list arrives.
    if let (SettingsScope::Repository(id), Some(set)) = (scope, overriding.as_mut()) {
        if own {
            set.insert(id);
        } else {
            set.remove(&id);
        }
    }
    let what = match scope {
        SettingsScope::Global => "The defaults",
        SettingsScope::Repository(_) if own => "Its own settings",
        SettingsScope::Repository(_) => "Uses the defaults",
    };
    match overriding.map(|set| set.len()) {
        None => what.to_owned(),
        Some(0) => format!("{what} · No repository has its own"),
        Some(1) => format!("{what} · 1 repository has its own"),
        Some(n) => format!("{what} · {n} repositories have their own"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: usize) -> RepositoryId {
        IDS.with(|ids| ids[n])
    }

    thread_local! {
        static IDS: Vec<RepositoryId> = {
            let mut ids: Vec<_> = (0..4).map(|_| RepositoryId::new_v7()).collect();
            ids.sort();
            ids
        };
    }

    fn overrides(n: usize, keys: Vec<SettingKey>, worktrees: bool) -> RepositoryOverrides {
        RepositoryOverrides {
            repository_id: id(n),
            keys,
            worktrees,
        }
    }

    #[test]
    fn each_page_counts_only_its_own_overrides() {
        let list = vec![
            overrides(1, vec![SettingKey::SourceControlDraft], false),
            overrides(2, vec![SettingKey::IssuesTracker], true),
            overrides(3, Vec::new(), true),
        ];
        assert_eq!(
            ScopedPage::SourceControl.overriding(&list),
            BTreeSet::from([id(1)])
        );
        assert_eq!(
            ScopedPage::Issues.overriding(&list),
            BTreeSet::from([id(2)])
        );
        assert_eq!(
            ScopedPage::Worktrees.overriding(&list),
            BTreeSet::from([id(2), id(3)])
        );
    }

    #[test]
    fn the_status_says_whose_values_show_and_how_many_repositories_have_their_own() {
        let two = BTreeSet::from([id(1), id(2)]);
        assert_eq!(
            scope_status(SettingsScope::Global, false, Some(&two)),
            "The defaults · 2 repositories have their own"
        );
        assert_eq!(
            scope_status(SettingsScope::Global, false, Some(&BTreeSet::new())),
            "The defaults · No repository has its own"
        );
        assert_eq!(
            scope_status(SettingsScope::Repository(id(1)), true, Some(&two)),
            "Its own settings · 2 repositories have their own"
        );
        // A repository that has just been reset no longer counts, before the list catches up.
        assert_eq!(
            scope_status(SettingsScope::Repository(id(1)), false, Some(&two)),
            "Uses the defaults · 1 repository has its own"
        );
        // One that has just saved its first override counts already.
        assert_eq!(
            scope_status(SettingsScope::Repository(id(3)), true, Some(&two)),
            "Its own settings · 3 repositories have their own"
        );
        assert_eq!(
            scope_status(SettingsScope::Global, false, None),
            "The defaults"
        );
    }
}
