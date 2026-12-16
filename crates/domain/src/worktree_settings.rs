//! Worktree settings (OT plan 4ae66d2c): where run worktrees go, how their branches are named and when they
//! are cleaned up. Set globally and overridden per repository; an unset field inherits.
//!
//! Three shapes, one per job:
//! - [`WorktreeSettings`] is a complete set of values: the built-in defaults, and what a scope
//!   effectively has after resolving.
//! - [`WorktreeOverrides`] is what one scope stores: a field is `None` when it inherits.
//! - [`WorktreeSettingsPatch`] is a partial update of one scope's overrides, with the three-state
//!   convention of [`Patch`]: absent keeps, `null` clears (inherit), a value sets.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Patch, RepositoryId};

/// The root worktrees go under when nothing else is set (OT plan 4ae66d2c). Stored and reported with its
/// `~` unexpanded; the user of the value expands it.
pub const DEFAULT_WORKTREE_ROOT: &str = "~/.openthrottle/worktrees";

/// The root cloned repositories and new projects go under when nothing else is set. Global only:
/// no repository overrides it. Stored and reported with its `~` unexpanded; the user of the value
/// expands it (see [`crate::RepositoriesLayout`]).
pub const DEFAULT_REPOSITORIES_ROOT: &str = "~/.openthrottle/repositories";

/// The folder of the dedicated browser profile (the browser the user signs in to sites in, and agents
/// then browse with). Global only. Stored and reported with its `~` unexpanded; the user of the
/// value expands it with [`crate::expand_home`].
pub const DEFAULT_BROWSER_ROOT: &str = "~/.openthrottle/browser";

/// The folder new browser profiles go under, each in `<root>/<id>` unless its folder is overridden
/// (plan 01a27bad-f70c). The original profile stays in [`DEFAULT_BROWSER_ROOT`].
pub const DEFAULT_BROWSER_PROFILES_ROOT: &str = "~/.openthrottle/browser-profiles";

/// The branch prefix a run's branch gets when nothing else is set.
pub const DEFAULT_BRANCH_PREFIX: &str = "ot/";

/// Whose settings: the global row, or one repository's overrides.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "camelCase")]
pub enum SettingsScope {
    Global,
    Repository(RepositoryId),
}

/// Whether and how submodules are initialised in a new worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Submodules {
    None,
    /// Initialise the top-level submodules, not recursively.
    Top,
    Recursive,
}

impl Submodules {
    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Top => "top",
            Self::Recursive => "recursive",
        }
    }

    /// The inverse of [`as_str`](Self::as_str).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::None, Self::Top, Self::Recursive]
            .into_iter()
            .find(|value| value.as_str() == text)
    }
}

/// How a new worktree's branch is named (OT plans 4ae66d2c, f2995bf7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BranchNaming {
    /// The prefix and a slug of the plan's title (or the chat's id), with no model call.
    StaticPrefix,
    /// The prefix and a short slug the background text model writes from the plan's title or the
    /// chat's first message, falling back to [`Self::StaticPrefix`]'s name when it writes none.
    Generated,
}

impl BranchNaming {
    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StaticPrefix => "staticPrefix",
            Self::Generated => "generated",
        }
    }

    /// Every mode, in the order a picker lists them.
    pub const ALL: [Self; 2] = [Self::Generated, Self::StaticPrefix];

    /// The inverse of [`as_str`](Self::as_str).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }
}

/// The "delete inactive worktrees" setting as one scope stores it: a number of days, or explicitly
/// off (which lets a repository turn off what the global setting turned on). On the wire it is a
/// number of days, or the string `"off"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InactiveDays {
    Off,
    /// One or more days; zero is refused by validation.
    Days(u32),
}

impl InactiveDays {
    /// The effective value: `None` is off.
    #[must_use]
    pub const fn days(self) -> Option<u32> {
        match self {
            Self::Off => None,
            Self::Days(days) => Some(days),
        }
    }
}

impl Serialize for InactiveDays {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Off => serializer.serialize_str("off"),
            Self::Days(days) => serializer.serialize_u32(*days),
        }
    }
}

impl<'de> Deserialize<'de> for InactiveDays {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Days(u32),
            Word(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Days(days) => Ok(Self::Days(days)),
            Raw::Word(word) if word == "off" => Ok(Self::Off),
            Raw::Word(word) => Err(serde::de::Error::custom(format!(
                "expected a number of days or \"off\", got {word:?}"
            ))),
        }
    }
}

/// A complete set of worktree settings: the built-in defaults, or what a scope effectively has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSettings {
    /// The root worktrees go under: an absolute path or `~/...`.
    pub location: Option<String>,
    pub start_from_remote: bool,
    pub submodules: Submodules,
    pub branch_naming: BranchNaming,
    /// Put in front of a run's branch; empty means no prefix, otherwise it ends in `/`.
    pub branch_prefix: String,
    /// Delete the worktree of a deleted plan or chat.
    pub delete_with_deleted: bool,
    pub delete_merged: bool,
    /// Delete worktrees untouched for this many days; `None` is off.
    pub inactive_days: Option<u32>,
    /// Also delete the branch of a merged worktree.
    pub delete_merged_branches: bool,
    /// Report what cleanup would remove and remove nothing.
    pub dry_run: bool,
}

impl WorktreeSettings {
    /// The built-in defaults (OT plan 4ae66d2c) with `location` as the root: `otd --worktrees` replaces
    /// [`DEFAULT_WORKTREE_ROOT`] here, never a stored value.
    #[must_use]
    pub fn built_in(location: impl Into<String>) -> Self {
        Self {
            location: Some(location.into()),
            start_from_remote: true,
            submodules: Submodules::None,
            branch_naming: BranchNaming::Generated,
            branch_prefix: DEFAULT_BRANCH_PREFIX.to_owned(),
            delete_with_deleted: false,
            delete_merged: false,
            inactive_days: None,
            delete_merged_branches: false,
            dry_run: false,
        }
    }
}

impl Default for WorktreeSettings {
    fn default() -> Self {
        Self::built_in(DEFAULT_WORKTREE_ROOT)
    }
}

/// What one scope stores: `None` is "not set here, inherit".
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeOverrides {
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub start_from_remote: Option<bool>,
    #[serde(default)]
    pub submodules: Option<Submodules>,
    #[serde(default)]
    pub branch_naming: Option<BranchNaming>,
    #[serde(default)]
    pub branch_prefix: Option<String>,
    #[serde(default)]
    pub delete_with_deleted: Option<bool>,
    #[serde(default)]
    pub delete_merged: Option<bool>,
    #[serde(default)]
    pub inactive_days: Option<InactiveDays>,
    #[serde(default)]
    pub delete_merged_branches: Option<bool>,
    #[serde(default)]
    pub dry_run: Option<bool>,
}

/// A partial update of one scope's [`WorktreeOverrides`]: per field, absent keeps it, `null`
/// clears it (the scope inherits again) and a value sets it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSettingsPatch {
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub location: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub start_from_remote: Patch<bool>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub submodules: Patch<Submodules>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub branch_naming: Patch<BranchNaming>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub branch_prefix: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub delete_with_deleted: Patch<bool>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub delete_merged: Patch<bool>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub inactive_days: Patch<InactiveDays>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub delete_merged_branches: Patch<bool>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub dry_run: Patch<bool>,
}

/// A setting value that cannot be saved.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum WorktreeSettingsError {
    #[error("the worktree location must be an absolute path or start with ~, not {0:?}")]
    Location(String),
    #[error("{prefix:?} is not a valid branch prefix: {why}")]
    BranchPrefix { prefix: String, why: &'static str },
    #[error("the inactive-days setting is 1 or more days, or off; 0 is not a number of days")]
    InactiveDays,
}

fn step<T: Clone>(slot: &mut Option<T>, patch: &Patch<T>) {
    match patch {
        Patch::Keep => {}
        Patch::Clear => *slot = None,
        Patch::Set(value) => *slot = Some(value.clone()),
    }
}

impl WorktreeOverrides {
    /// Apply a patch (already [normalized](WorktreeSettingsPatch::normalized)).
    pub fn apply(&mut self, patch: &WorktreeSettingsPatch) {
        step(&mut self.location, &patch.location);
        step(&mut self.start_from_remote, &patch.start_from_remote);
        step(&mut self.submodules, &patch.submodules);
        step(&mut self.branch_naming, &patch.branch_naming);
        step(&mut self.branch_prefix, &patch.branch_prefix);
        step(&mut self.delete_with_deleted, &patch.delete_with_deleted);
        step(&mut self.delete_merged, &patch.delete_merged);
        step(&mut self.inactive_days, &patch.inactive_days);
        step(
            &mut self.delete_merged_branches,
            &patch.delete_merged_branches,
        );
        step(&mut self.dry_run, &patch.dry_run);
    }
}

impl WorktreeSettingsPatch {
    /// The patch with its values checked and tidied, or the first one that cannot be saved: the
    /// location is trimmed and must be absolute or start with `~`, the branch prefix is
    /// [normalized](normalize_branch_prefix) and must make a valid branch name, and the day count
    /// must be 1 or more.
    pub fn normalized(mut self) -> Result<Self, WorktreeSettingsError> {
        if let Patch::Set(location) = &mut self.location {
            *location = check_location(location)?;
        }
        if let Patch::Set(prefix) = &mut self.branch_prefix {
            *prefix = check_branch_prefix(prefix)?;
        }
        if matches!(self.inactive_days, Patch::Set(InactiveDays::Days(0))) {
            return Err(WorktreeSettingsError::InactiveDays);
        }
        Ok(self)
    }
}

/// A location root: absolute, or `~` / `~/...`. Returns it trimmed.
pub fn check_location(location: &str) -> Result<String, WorktreeSettingsError> {
    let trimmed = location.trim();
    let home = trimmed == "~" || trimmed.starts_with("~/");
    if home || (trimmed.starts_with('/') && trimmed.len() > 1) {
        Ok(trimmed.to_owned())
    } else {
        Err(WorktreeSettingsError::Location(location.to_owned()))
    }
}

/// A branch prefix with its trailing `/` added when missing; empty (no prefix) stays empty.
#[must_use]
pub fn normalize_branch_prefix(prefix: &str) -> String {
    let prefix = prefix.trim();
    if prefix.is_empty() || prefix.ends_with('/') {
        prefix.to_owned()
    } else {
        format!("{prefix}/")
    }
}

/// Normalize a branch prefix and check it is one git accepts: the equivalent of
/// `git check-ref-format --branch <prefix>x`, done in Rust because the domain does no I/O.
pub fn check_branch_prefix(prefix: &str) -> Result<String, WorktreeSettingsError> {
    let normalized = normalize_branch_prefix(prefix);
    if normalized.is_empty() {
        return Ok(normalized);
    }
    match ref_name_problem(&format!("{normalized}x")) {
        None => Ok(normalized),
        Some(why) => Err(WorktreeSettingsError::BranchPrefix {
            prefix: prefix.to_owned(),
            why,
        }),
    }
}

/// Why `name` is not a valid branch name per `git check-ref-format --branch`, if it is not.
fn ref_name_problem(name: &str) -> Option<&'static str> {
    if name.starts_with('-') {
        return Some("a branch name cannot start with '-'");
    }
    if name == "@" {
        return Some("a branch name cannot be '@'");
    }
    if name.contains("..") {
        return Some("it cannot contain '..'");
    }
    if name.contains("@{") {
        return Some("it cannot contain '@{'");
    }
    if name.ends_with('.') {
        return Some("it cannot end with '.'");
    }
    if name
        .chars()
        .any(|c| c.is_control() || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
    {
        return Some("it cannot contain spaces, control characters or any of ~ ^ : ? * [ \\");
    }
    for part in name.split('/') {
        if part.is_empty() {
            return Some("it cannot start with '/' or contain '//'");
        }
        if part.starts_with('.') {
            return Some("no part of it may start with '.'");
        }
        if part.ends_with(".lock") {
            return Some("no part of it may end with '.lock'");
        }
    }
    None
}

/// Where a setting's effective value came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingSource {
    /// The built-in default.
    Default,
    /// The global row.
    Global,
    /// The repository's override.
    Repository,
}

/// The [`SettingSource`] of each setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSettingSources {
    pub location: SettingSource,
    pub start_from_remote: SettingSource,
    pub submodules: SettingSource,
    pub branch_naming: SettingSource,
    pub branch_prefix: SettingSource,
    pub delete_with_deleted: SettingSource,
    pub delete_merged: SettingSource,
    pub inactive_days: SettingSource,
    pub delete_merged_branches: SettingSource,
    pub dry_run: SettingSource,
}

/// Effective settings and where each value came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedWorktreeSettings {
    pub settings: WorktreeSettings,
    pub sources: WorktreeSettingSources,
}

/// The first of the repository's and the global row's values that is set, else the default.
fn pick<T: Clone>(repository: Option<&T>, global: Option<&T>, default: &T) -> (T, SettingSource) {
    if let Some(value) = repository {
        (value.clone(), SettingSource::Repository)
    } else if let Some(value) = global {
        (value.clone(), SettingSource::Global)
    } else {
        (default.clone(), SettingSource::Default)
    }
}

/// Resolve a scope's effective settings: a repository's set field wins over the global row's,
/// which wins over the built-in default. A NULL (`None`) field never wins. Pass `None` as the
/// repository row to resolve the global scope itself (no repository, or one with no overrides).
#[must_use]
pub fn resolve_worktree_settings(
    global: &WorktreeOverrides,
    repository: Option<&WorktreeOverrides>,
    default: &WorktreeSettings,
) -> ResolvedWorktreeSettings {
    let none = WorktreeOverrides::default();
    let repo = repository.unwrap_or(&none);
    let default_location = default.location.clone().unwrap_or_default();
    let (location, location_source) = pick(
        repo.location.as_ref(),
        global.location.as_ref(),
        &default_location,
    );
    let location = (location_source != SettingSource::Default || default.location.is_some())
        .then_some(location);
    let (start_from_remote, start_from_remote_source) = pick(
        repo.start_from_remote.as_ref(),
        global.start_from_remote.as_ref(),
        &default.start_from_remote,
    );
    let (submodules, submodules_source) = pick(
        repo.submodules.as_ref(),
        global.submodules.as_ref(),
        &default.submodules,
    );
    let (branch_naming, branch_naming_source) = pick(
        repo.branch_naming.as_ref(),
        global.branch_naming.as_ref(),
        &default.branch_naming,
    );
    let (branch_prefix, branch_prefix_source) = pick(
        repo.branch_prefix.as_ref(),
        global.branch_prefix.as_ref(),
        &default.branch_prefix,
    );
    let (delete_with_deleted, delete_with_deleted_source) = pick(
        repo.delete_with_deleted.as_ref(),
        global.delete_with_deleted.as_ref(),
        &default.delete_with_deleted,
    );
    let (delete_merged, delete_merged_source) = pick(
        repo.delete_merged.as_ref(),
        global.delete_merged.as_ref(),
        &default.delete_merged,
    );
    let default_inactive = default
        .inactive_days
        .map_or(InactiveDays::Off, InactiveDays::Days);
    let (inactive_days, inactive_days_source) = pick(
        repo.inactive_days.as_ref(),
        global.inactive_days.as_ref(),
        &default_inactive,
    );
    let (delete_merged_branches, delete_merged_branches_source) = pick(
        repo.delete_merged_branches.as_ref(),
        global.delete_merged_branches.as_ref(),
        &default.delete_merged_branches,
    );
    let (dry_run, dry_run_source) = pick(
        repo.dry_run.as_ref(),
        global.dry_run.as_ref(),
        &default.dry_run,
    );
    ResolvedWorktreeSettings {
        settings: WorktreeSettings {
            location,
            start_from_remote,
            submodules,
            branch_naming,
            branch_prefix,
            delete_with_deleted,
            delete_merged,
            inactive_days: inactive_days.days(),
            delete_merged_branches,
            dry_run,
        },
        sources: WorktreeSettingSources {
            location: location_source,
            start_from_remote: start_from_remote_source,
            submodules: submodules_source,
            branch_naming: branch_naming_source,
            branch_prefix: branch_prefix_source,
            delete_with_deleted: delete_with_deleted_source,
            delete_merged: delete_merged_source,
            inactive_days: inactive_days_source,
            delete_merged_branches: delete_merged_branches_source,
            dry_run: dry_run_source,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_wins_over_global_over_default() {
        let default = WorktreeSettings::default();
        let global = WorktreeOverrides {
            branch_prefix: Some("g/".to_owned()),
            dry_run: Some(true),
            inactive_days: Some(InactiveDays::Days(30)),
            ..WorktreeOverrides::default()
        };
        let repo = WorktreeOverrides {
            branch_prefix: Some("r/".to_owned()),
            inactive_days: Some(InactiveDays::Off),
            ..WorktreeOverrides::default()
        };

        let global_only = resolve_worktree_settings(&global, None, &default);
        assert_eq!(global_only.settings.branch_prefix, "g/");
        assert_eq!(global_only.sources.branch_prefix, SettingSource::Global);
        assert_eq!(global_only.settings.inactive_days, Some(30));
        assert_eq!(global_only.sources.location, SettingSource::Default);
        assert_eq!(global_only.settings.location, default.location);

        let resolved = resolve_worktree_settings(&global, Some(&repo), &default);
        assert_eq!(resolved.settings.branch_prefix, "r/");
        assert_eq!(resolved.sources.branch_prefix, SettingSource::Repository);
        // The repository turned a global setting off explicitly.
        assert_eq!(resolved.settings.inactive_days, None);
        assert_eq!(resolved.sources.inactive_days, SettingSource::Repository);
        // A field the repository leaves NULL falls back to the global value.
        assert!(resolved.settings.dry_run);
        assert_eq!(resolved.sources.dry_run, SettingSource::Global);
        // And one nobody set falls back to the default.
        assert!(resolved.settings.start_from_remote);
        assert_eq!(resolved.sources.start_from_remote, SettingSource::Default);
    }

    #[test]
    fn an_empty_prefix_is_a_value_not_an_inherit() {
        let default = WorktreeSettings::default();
        let global = WorktreeOverrides {
            branch_prefix: Some(String::new()),
            ..WorktreeOverrides::default()
        };
        let resolved = resolve_worktree_settings(&global, None, &default);
        assert_eq!(resolved.settings.branch_prefix, "");
        assert_eq!(resolved.sources.branch_prefix, SettingSource::Global);
    }

    #[test]
    fn the_flag_replaces_the_default_but_not_a_stored_value() {
        let default = WorktreeSettings::built_in("/flag/root");
        let none = WorktreeOverrides::default();
        let resolved = resolve_worktree_settings(&none, None, &default);
        assert_eq!(resolved.settings.location.as_deref(), Some("/flag/root"));
        let stored = WorktreeOverrides {
            location: Some("/saved".to_owned()),
            ..WorktreeOverrides::default()
        };
        let resolved = resolve_worktree_settings(&stored, None, &default);
        assert_eq!(resolved.settings.location.as_deref(), Some("/saved"));
    }

    #[test]
    fn prefixes_gain_a_trailing_slash() {
        assert_eq!(normalize_branch_prefix("ot"), "ot/");
        assert_eq!(normalize_branch_prefix("ot/"), "ot/");
        assert_eq!(normalize_branch_prefix("a/b"), "a/b/");
        assert_eq!(normalize_branch_prefix(""), "");
        assert_eq!(normalize_branch_prefix("  "), "");
    }

    #[test]
    fn prefixes_are_checked_like_git_does() {
        for good in ["", "ot", "ot/", "feature/matt", "a-b_c.d/"] {
            assert!(check_branch_prefix(good).is_ok(), "{good:?}");
        }
        for bad in [
            "a b", "a..b", "a~", "a^", "a:", "a?", "a*", "a[", "a\\b", "/a", "a//b", ".a", "a/.b",
            "a.lock", "-a", "a@{", "a\u{7}",
        ] {
            assert!(check_branch_prefix(bad).is_err(), "{bad:?}");
        }
        assert_eq!(check_branch_prefix("ot").as_deref(), Ok("ot/"));
    }

    #[test]
    fn locations_are_absolute_or_home_relative() {
        assert_eq!(check_location(" /a/b ").as_deref(), Ok("/a/b"));
        assert_eq!(check_location("~").as_deref(), Ok("~"));
        assert_eq!(check_location("~/wt").as_deref(), Ok("~/wt"));
        for bad in ["", "  ", "relative/path", "./x", "~other/x", "/"] {
            assert!(check_location(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_patch_is_validated_and_applied_per_field() -> Result<(), WorktreeSettingsError> {
        let patch = WorktreeSettingsPatch {
            location: Patch::Set("~/wt".to_owned()),
            branch_prefix: Patch::Set("mine".to_owned()),
            inactive_days: Patch::Set(InactiveDays::Days(7)),
            dry_run: Patch::Set(true),
            ..WorktreeSettingsPatch::default()
        }
        .normalized()?;
        assert_eq!(patch.branch_prefix, Patch::Set("mine/".to_owned()));
        let mut row = WorktreeOverrides {
            submodules: Some(Submodules::Top),
            dry_run: Some(false),
            ..WorktreeOverrides::default()
        };
        row.apply(&patch);
        assert_eq!(row.location.as_deref(), Some("~/wt"));
        assert_eq!(row.submodules, Some(Submodules::Top));
        assert_eq!(row.dry_run, Some(true));
        row.apply(&WorktreeSettingsPatch {
            dry_run: Patch::Clear,
            ..WorktreeSettingsPatch::default()
        });
        assert_eq!(row.dry_run, None);

        for bad in [
            WorktreeSettingsPatch {
                location: Patch::Set("nope".to_owned()),
                ..WorktreeSettingsPatch::default()
            },
            WorktreeSettingsPatch {
                branch_prefix: Patch::Set("a b".to_owned()),
                ..WorktreeSettingsPatch::default()
            },
            WorktreeSettingsPatch {
                inactive_days: Patch::Set(InactiveDays::Days(0)),
                ..WorktreeSettingsPatch::default()
            },
        ] {
            assert!(bad.normalized().is_err());
        }
        Ok(())
    }

    #[test]
    fn the_wire_forms_are_stable() -> Result<(), serde_json::Error> {
        let patch: WorktreeSettingsPatch = serde_json::from_str(
            r#"{"submodules":"recursive","branchNaming":"staticPrefix","inactiveDays":"off","location":null}"#,
        )?;
        assert_eq!(patch.submodules, Patch::Set(Submodules::Recursive));
        assert_eq!(patch.branch_naming, Patch::Set(BranchNaming::StaticPrefix));
        assert_eq!(
            serde_json::from_str::<BranchNaming>(r#""generated""#)?,
            BranchNaming::Generated
        );
        for mode in BranchNaming::ALL {
            assert_eq!(BranchNaming::parse(mode.as_str()), Some(mode));
            assert_eq!(
                serde_json::to_string(&mode)?,
                format!("\"{}\"", mode.as_str())
            );
        }
        assert_eq!(BranchNaming::parse("random"), None);
        assert_eq!(patch.inactive_days, Patch::Set(InactiveDays::Off));
        assert_eq!(patch.location, Patch::Clear);
        assert_eq!(patch.dry_run, Patch::Keep);
        assert_eq!(
            serde_json::from_str::<InactiveDays>("14")?,
            InactiveDays::Days(14)
        );
        assert!(serde_json::from_str::<InactiveDays>("\"never\"").is_err());
        assert_eq!(
            serde_json::to_string(&SettingsScope::Global)?,
            r#"{"kind":"global"}"#
        );
        Ok(())
    }
}
