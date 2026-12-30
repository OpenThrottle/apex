//! A repository's shared project config, its committed `.openthrottle/project.json` (plan
//! 01a2bf50): what every teammate who clones it starts from. Reading the file is `ot-git`'s
//! (`project_config`); these are the shapes that cross the API.

use serde::{Deserialize, Serialize};

use crate::{ProjectId, RepositoryId, SettingSource, SettingsScope, Submodules};

/// Where a new thread works in a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThreadMode {
    /// In the repository's own checkout.
    Checkout,
    /// In a new worktree.
    Worktree,
}

impl ThreadMode {
    /// Every mode, in the order a picker lists them.
    pub const ALL: [Self; 2] = [Self::Checkout, Self::Worktree];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Checkout => "checkout",
            Self::Worktree => "worktree",
        }
    }

    /// The inverse of [`as_str`](Self::as_str).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }
}

/// Where new threads start (plan 01a2bf50): the global `chat.defaultThreadMode`, each repository's
/// own or its project's, and what each repository's `project.json` says. The one place the rule lives, so otd and
/// the composer cannot disagree.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadModeDefaults {
    #[serde(default)]
    pub global: Option<ThreadMode>,
    /// Only the projects with a setting of their own, for the settings page of one.
    #[serde(default)]
    pub projects: Vec<ProjectThreadMode>,
    /// Only the repositories with a setting of their own, or whose project has one.
    #[serde(default)]
    pub repositories: Vec<RepositoryThreadMode>,
    /// Only the repositories whose file gives a mode.
    #[serde(default)]
    pub files: Vec<RepositoryThreadMode>,
}

/// The mode one repository gives, in its setting or in its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryThreadMode {
    pub repository_id: RepositoryId,
    pub mode: ThreadMode,
    /// The repository sets none itself: this is the setting of the project it follows.
    #[serde(default)]
    pub from_project: bool,
}

/// The mode a project sets for the repositories that follow it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectThreadMode {
    pub project_id: ProjectId,
    pub mode: ThreadMode,
}

impl ThreadModeDefaults {
    /// What `scope` itself sets.
    #[must_use]
    pub fn own(&self, scope: SettingsScope) -> Option<ThreadMode> {
        match scope {
            SettingsScope::Global => self.global,
            SettingsScope::Project(id) => {
                let own = self.projects.iter().find(|own| own.project_id == id)?;
                Some(own.mode)
            }
            SettingsScope::Repository(id) => {
                let mut own = self.repositories.iter().filter(|own| !own.from_project);
                Some(own.find(|own| own.repository_id == id)?.mode)
            }
        }
    }

    /// What applies at `scope`, and what says so.
    #[must_use]
    pub fn resolve_at(&self, scope: SettingsScope) -> (ThreadMode, SettingSource) {
        match scope {
            SettingsScope::Global => self.resolve(&[]),
            SettingsScope::Repository(id) => self.resolve(&[id]),
            SettingsScope::Project(_) => match self.own(scope) {
                Some(mode) => (mode, SettingSource::Project),
                None => self.resolve(&[]),
            },
        }
    }

    /// Where a new thread in `repositories` starts, and what says so. The first repository
    /// decides: its own setting, then its project's, then the global one, then its file, then its checkout. Whether
    /// that repository can take a worktree at all is for the caller to check.
    #[must_use]
    pub fn resolve(&self, repositories: &[RepositoryId]) -> (ThreadMode, SettingSource) {
        let of_first = |modes: &[RepositoryThreadMode]| {
            let first = repositories.first()?;
            let found = modes.iter().find(|one| one.repository_id == *first)?;
            Some(*found)
        };
        if let Some(found) = of_first(&self.repositories) {
            let source = if found.from_project {
                SettingSource::Project
            } else {
                SettingSource::Repository
            };
            (found.mode, source)
        } else if let Some(mode) = self.global {
            (mode, SettingSource::Global)
        } else if let Some(found) = of_first(&self.files) {
            (found.mode, SettingSource::ProjectFile)
        } else {
            (ThreadMode::Checkout, SettingSource::Default)
        }
    }
}

/// The worktree settings the file may give a default for. The others stay personal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectWorktreeDefaults {
    #[serde(default)]
    pub start_from_remote: Option<bool>,
    #[serde(default)]
    pub submodules: Option<Submodules>,
}

/// An action from the file. The file gives it no id: its repository and its name, ignoring ASCII case as the
/// store does for the user's own actions, identify it
/// ([`ProjectActionId::shared`](crate::ProjectActionId::shared)).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedAction {
    /// Trimmed, 1 to [`ACTION_NAME_MAX`](crate::ACTION_NAME_MAX) characters, unique in the file.
    pub name: String,
    /// The shell command, not blank, as written.
    pub command: String,
    /// Run it in the thread's worktree when the thread settles.
    #[serde(default)]
    pub run_on_settle: bool,
    /// Stop its terminals when the thread that started them settles.
    #[serde(default)]
    pub stop_on_settle: bool,
    /// Where what it starts is served: http or https.
    #[serde(default)]
    pub preview_url: Option<String>,
    /// Open `preview_url` by itself once it answers; means nothing without one.
    #[serde(default)]
    pub open_preview: bool,
}

/// What the file holds, as it reads now. Empty when there is no file or it is unusable.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectConfig {
    /// The path of an image, relative to the repository's root. Only its form was checked: whoever
    /// reads the image must still see that it exists and lies inside the checkout;
    /// `projectConfig.get` did, and leaves it out with a warning when it cannot be used.
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub default_thread_mode: Option<ThreadMode>,
    #[serde(default)]
    pub worktree: ProjectWorktreeDefaults,
    /// In the file's order, at most
    /// [`MAX_ACTIONS_PER_REPOSITORY`](crate::MAX_ACTIONS_PER_REPOSITORY).
    #[serde(default)]
    pub actions: Vec<SharedAction>,
    /// What was wrong with the file or one of its values, each a full sentence for the user; the
    /// value concerned is absent above.
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_threads_mode_is_the_first_repositorys() {
        use ThreadMode::{Checkout, Worktree};
        let (a, b) = (RepositoryId::new_v7(), RepositoryId::new_v7());
        let of = |repository_id, mode| RepositoryThreadMode {
            repository_id,
            mode,
            from_project: false,
        };
        let mut defaults = ThreadModeDefaults::default();
        assert_eq!(defaults.resolve(&[a]), (Checkout, SettingSource::Default));
        assert_eq!(defaults.resolve(&[]), (Checkout, SettingSource::Default));

        defaults.files = vec![of(a, Worktree)];
        assert_eq!(
            defaults.resolve(&[a, b]),
            (Worktree, SettingSource::ProjectFile)
        );
        assert_eq!(
            defaults.resolve(&[b, a]),
            (Checkout, SettingSource::Default)
        );

        defaults.global = Some(Checkout);
        assert_eq!(defaults.resolve(&[a]), (Checkout, SettingSource::Global));
        assert_eq!(defaults.resolve(&[]), (Checkout, SettingSource::Global));

        defaults.repositories = vec![of(a, Worktree)];
        assert_eq!(
            defaults.resolve(&[a, b]),
            (Worktree, SettingSource::Repository)
        );
        assert_eq!(defaults.resolve(&[b, a]), (Checkout, SettingSource::Global));

        let at = SettingsScope::Repository(a);
        assert_eq!(defaults.own(at), Some(Worktree));

        defaults.repositories[0].from_project = true;
        assert_eq!(defaults.resolve(&[a]), (Worktree, SettingSource::Project));
        assert_eq!(defaults.own(at), None);

        let project_id = ProjectId::new_v7();
        let project = SettingsScope::Project(project_id);
        assert_eq!(
            defaults.resolve_at(project),
            (Checkout, SettingSource::Global)
        );
        let mode = Worktree;
        defaults.projects = vec![ProjectThreadMode { project_id, mode }];
        assert_eq!(
            defaults.resolve_at(project),
            (Worktree, SettingSource::Project)
        );
    }
}
