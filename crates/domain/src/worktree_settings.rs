//! Worktree settings (OT plan 4ae66d2c): where run worktrees go, how their branches are named and when they
//! are cleaned up. Set globally and overridden per project and per repository; an unset field inherits.
//!
//! Three shapes, one per job:
//! - [`WorktreeSettings`] is a complete set of values: the built-in defaults, and what a scope
//!   effectively has after resolving.
//! - [`WorktreeOverrides`] is what one scope stores: a field is `None` when it inherits.
//! - [`WorktreeSettingsPatch`] is a partial update of one scope's overrides, with the three-state
//!   convention of [`Patch`]: absent keeps, `null` clears (inherit), a value sets.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{ChatId, Patch, ProjectId, ProjectWorktreeDefaults, RepositoryId};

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

/// The branch prefix a thread's branch gets when no scope sets one (plan 01a2bf4f, decision 11).
pub const DEFAULT_THREAD_BRANCH_PREFIX: &str = "chat/";

/// The prefixes [`BranchNaming::Semantic`] chooses from, without their `/`.
pub const SEMANTIC_BRANCH_PREFIXES: [&str; 7] =
    ["feat", "fix", "chore", "docs", "refactor", "test", "perf"];

/// The longest [`WorktreeSettings::branch_instructions`], in characters.
pub const BRANCH_INSTRUCTIONS_MAX: usize = 500;

/// Whose settings: the global row, or one project's or one repository's overrides. A repository
/// inherits its project's values and those the global ones (plan 01a2bf4f).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "camelCase")]
pub enum SettingsScope {
    Global,
    Project(ProjectId),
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

/// How a new worktree's branch is named (OT plans 4ae66d2c, f2995bf7, 01a2bf4f). A mode that asks the
/// background text model takes [`Self::StaticPrefix`]'s name when nothing usable comes back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BranchNaming {
    /// The prefix and a slug of the plan's title (or the chat's id), with no model call.
    StaticPrefix,
    /// The prefix and a short slug the background text model writes from the plan's title or the
    /// chat's first message.
    Generated,
    /// One of [`SEMANTIC_BRANCH_PREFIXES`] and a slug, both the model's: `fix/flaky-login`. The
    /// branch prefix is not used.
    Semantic,
    /// The whole name is the model's, following [`WorktreeSettings::branch_instructions`]. The
    /// branch prefix is not used.
    Custom,
}

impl BranchNaming {
    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StaticPrefix => "staticPrefix",
            Self::Generated => "generated",
            Self::Semantic => "semantic",
            Self::Custom => "custom",
        }
    }

    /// Every mode, in the order a picker lists them.
    pub const ALL: [Self; 4] = [
        Self::Generated,
        Self::Semantic,
        Self::Custom,
        Self::StaticPrefix,
    ];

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
    /// A file of the repository with git sparse-checkout patterns (non-cone), as a path from its
    /// root: a new worktree holds only what they match. Empty is a full checkout.
    #[serde(default)]
    pub sparse_patterns_path: String,
    /// Fill new worktrees from a copy-on-write clone of a cached checkout (macOS only, beta).
    #[serde(default)]
    pub fast_clone: bool,
    /// Start making a new thread's worktree while its first message is typed (beta).
    #[serde(default)]
    pub prepare_while_typing: bool,
    pub branch_naming: BranchNaming,
    /// Put in front of a run's branch; empty means no prefix, otherwise it ends in `/`.
    pub branch_prefix: String,
    /// How [`BranchNaming::Custom`] names a branch, in the user's words; empty is none, and the
    /// static name is used.
    #[serde(default)]
    pub branch_instructions: String,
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
            sparse_patterns_path: String::new(),
            fast_clone: false,
            prepare_while_typing: false,
            branch_naming: BranchNaming::Generated,
            branch_prefix: DEFAULT_BRANCH_PREFIX.to_owned(),
            branch_instructions: String::new(),
            delete_with_deleted: false,
            delete_merged: false,
            inactive_days: None,
            delete_merged_branches: false,
            dry_run: false,
        }
    }

    /// Whether naming a branch asks the background text model at all.
    #[must_use]
    pub fn asks_for_branch_name(&self) -> bool {
        match self.branch_naming {
            BranchNaming::StaticPrefix => false,
            BranchNaming::Generated | BranchNaming::Semantic => true,
            BranchNaming::Custom => !self.branch_instructions.trim().is_empty(),
        }
    }

    /// The prefix of a thread's branch: the branch prefix once any scope sets it (`source`), else
    /// [`DEFAULT_THREAD_BRANCH_PREFIX`], not a loop run's default.
    #[must_use]
    pub fn thread_branch_prefix(&self, source: SettingSource) -> &str {
        match source {
            SettingSource::Default => DEFAULT_THREAD_BRANCH_PREFIX,
            _ => &self.branch_prefix,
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
    pub sparse_patterns_path: Option<String>,
    #[serde(default)]
    pub fast_clone: Option<bool>,
    #[serde(default)]
    pub prepare_while_typing: Option<bool>,
    #[serde(default)]
    pub branch_naming: Option<BranchNaming>,
    #[serde(default)]
    pub branch_prefix: Option<String>,
    #[serde(default)]
    pub branch_instructions: Option<String>,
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
    pub sparse_patterns_path: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub fast_clone: Patch<bool>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub prepare_while_typing: Patch<bool>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub branch_naming: Patch<BranchNaming>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub branch_prefix: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub branch_instructions: Patch<String>,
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
    #[error(
        "the branch naming instructions are {0} characters long; the most is {BRANCH_INSTRUCTIONS_MAX}"
    )]
    BranchInstructions(usize),
    #[error("{path:?} cannot be the sparse checkout pattern file: {why}")]
    SparsePatternsPath { path: String, why: &'static str },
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
        step(&mut self.sparse_patterns_path, &patch.sparse_patterns_path);
        step(&mut self.fast_clone, &patch.fast_clone);
        step(&mut self.prepare_while_typing, &patch.prepare_while_typing);
        step(&mut self.branch_naming, &patch.branch_naming);
        step(&mut self.branch_prefix, &patch.branch_prefix);
        step(&mut self.branch_instructions, &patch.branch_instructions);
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
    /// [normalized](normalize_branch_prefix) and must make a valid branch name, the sparse checkout
    /// pattern file must be [inside the repository](check_sparse_patterns_path), the branch
    /// instructions are trimmed (blank ones inherit) and at most [`BRANCH_INSTRUCTIONS_MAX`]
    /// characters, and the day count must be 1 or more.
    pub fn normalized(mut self) -> Result<Self, WorktreeSettingsError> {
        if let Patch::Set(location) = &mut self.location {
            *location = check_location(location)?;
        }
        if let Patch::Set(prefix) = &mut self.branch_prefix {
            *prefix = check_branch_prefix(prefix)?;
        }
        if let Patch::Set(path) = &mut self.sparse_patterns_path {
            *path = check_sparse_patterns_path(path)?;
        }
        if let Patch::Set(text) = &self.branch_instructions {
            let text = text.trim();
            let length = text.chars().count();
            if length > BRANCH_INSTRUCTIONS_MAX {
                return Err(WorktreeSettingsError::BranchInstructions(length));
            }
            self.branch_instructions = if text.is_empty() {
                Patch::Clear
            } else {
                Patch::Set(text.to_owned())
            };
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
    if home || (crate::is_absolute_path(trimmed) && trimmed.len() > 1) {
        Ok(trimmed.to_owned())
    } else {
        Err(WorktreeSettingsError::Location(location.to_owned()))
    }
}

/// The sparse checkout pattern file as a path from the repository's root, with `/` between its
/// parts and no `.` ones; empty (a full checkout) stays empty. One that is absolute or leaves the
/// repository is refused.
pub fn check_sparse_patterns_path(path: &str) -> Result<String, WorktreeSettingsError> {
    let refused = |why| {
        Err(WorktreeSettingsError::SparsePatternsPath {
            path: path.to_owned(),
            why,
        })
    };
    let trimmed = path.trim();
    if trimmed.chars().any(char::is_control) {
        return refused("it cannot contain control characters");
    }
    let drive = matches!(trimmed.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic());
    if trimmed.starts_with(['/', '\\']) || trimmed == "~" || trimmed.starts_with("~/") || drive {
        return refused("it must be a path from the repository's root, such as .sparse-checkout");
    }
    if trimmed.split(['/', '\\']).any(|part| part == "..") {
        return refused("it cannot leave the repository");
    }
    let parts: Vec<&str> = trimmed
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.is_empty() && !trimmed.is_empty() {
        return refused("it must name a file");
    }
    Ok(parts.join("/"))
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
    /// The repository's committed `.openthrottle/project.json` (plan 01a2bf50).
    ProjectFile,
    /// The global row.
    Global,
    /// The override of the project the repository follows.
    Project,
    /// The repository's override.
    Repository,
}

impl SettingSource {
    /// What an otd without the setting reports nothing for.
    const fn unset() -> Self {
        Self::Default
    }
}

/// The [`SettingSource`] of each setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSettingSources {
    pub location: SettingSource,
    pub start_from_remote: SettingSource,
    pub submodules: SettingSource,
    #[serde(default = "SettingSource::unset")]
    pub sparse_patterns_path: SettingSource,
    #[serde(default = "SettingSource::unset")]
    pub fast_clone: SettingSource,
    #[serde(default = "SettingSource::unset")]
    pub prepare_while_typing: SettingSource,
    pub branch_naming: SettingSource,
    pub branch_prefix: SettingSource,
    #[serde(default = "SettingSource::unset")]
    pub branch_instructions: SettingSource,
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

impl ResolvedWorktreeSettings {
    /// The prefix of a thread's branch ([`WorktreeSettings::thread_branch_prefix`]).
    #[must_use]
    pub fn thread_branch_prefix(&self) -> &str {
        self.settings
            .thread_branch_prefix(self.sources.branch_prefix)
    }

    /// The static name of a thread's branch: the prefix and the first 8 characters of the chat's
    /// id (`chat/01a2bf4f`), or `chat-01a2bf4f` under an empty prefix, where the id alone would
    /// read as a commit. The service gives it to a thread whose branch nobody named, and the
    /// runner names only a branch that is exactly this one, so a typed name is never replaced.
    #[must_use]
    pub fn thread_branch(&self, chat: ChatId) -> String {
        let id = chat.to_string();
        let id8 = id.get(..8).unwrap_or(&id);
        match self.thread_branch_prefix() {
            "" => format!("chat-{id8}"),
            prefix => format!("{prefix}{id8}"),
        }
    }
}

/// The rows a scope's settings are resolved from, each `None` when the scope has no such layer.
#[derive(Clone, Copy, Debug)]
pub struct WorktreeLayers<'a> {
    pub repository: Option<&'a WorktreeOverrides>,
    pub project: Option<&'a WorktreeOverrides>,
    pub global: &'a WorktreeOverrides,
    /// What the repository's `project.json` gives: it comes after every row.
    pub file: ProjectWorktreeDefaults,
}

impl WorktreeLayers<'_> {
    /// [`Self::pick`] for a value the repository's `project.json` may give: it comes after every
    /// row and before the default.
    fn pick_with_file<T: Clone>(
        &self,
        field: impl Fn(&WorktreeOverrides) -> Option<&T>,
        file: Option<&T>,
        default: &T,
    ) -> (T, SettingSource) {
        match (self.pick(field, default), file) {
            ((_, SettingSource::Default), Some(value)) => {
                (value.clone(), SettingSource::ProjectFile)
            }
            (picked, _) => picked,
        }
    }

    /// The first layer whose `field` is set, else the default.
    fn pick<T: Clone>(
        &self,
        field: impl Fn(&WorktreeOverrides) -> Option<&T>,
        default: &T,
    ) -> (T, SettingSource) {
        let layers = [
            (self.repository, SettingSource::Repository),
            (self.project, SettingSource::Project),
            (Some(self.global), SettingSource::Global),
        ];
        layers
            .into_iter()
            .find_map(|(row, source)| Some((row.and_then(&field)?.clone(), source)))
            .unwrap_or_else(|| (default.clone(), SettingSource::Default))
    }
}

/// Resolve a scope's effective settings: a repository's set field wins over its project's, which
/// wins over the global row's, which wins over what the repository's `project.json` gives, which
/// wins over the built-in default. A NULL (`None`) field never wins. Leave a layer `None`, and the
/// file empty, to resolve a scope above it (a project has no repository row, the global scope
/// neither).
#[must_use]
pub fn resolve_worktree_settings(
    layers: WorktreeLayers<'_>,
    default: &WorktreeSettings,
) -> ResolvedWorktreeSettings {
    let default_location = default.location.clone().unwrap_or_default();
    let (location, location_source) = layers.pick(|row| row.location.as_ref(), &default_location);
    let location = (location_source != SettingSource::Default || default.location.is_some())
        .then_some(location);
    let (start_from_remote, start_from_remote_source) = layers.pick_with_file(
        |row| row.start_from_remote.as_ref(),
        layers.file.start_from_remote.as_ref(),
        &default.start_from_remote,
    );
    let (submodules, submodules_source) = layers.pick_with_file(
        |row| row.submodules.as_ref(),
        layers.file.submodules.as_ref(),
        &default.submodules,
    );
    let (sparse_patterns_path, sparse_patterns_path_source) = layers.pick(
        |row| row.sparse_patterns_path.as_ref(),
        &default.sparse_patterns_path,
    );
    let (fast_clone, fast_clone_source) =
        layers.pick(|row| row.fast_clone.as_ref(), &default.fast_clone);
    let (prepare_while_typing, prepare_while_typing_source) = layers.pick(
        |row| row.prepare_while_typing.as_ref(),
        &default.prepare_while_typing,
    );
    let (branch_naming, branch_naming_source) =
        layers.pick(|row| row.branch_naming.as_ref(), &default.branch_naming);
    let (branch_prefix, branch_prefix_source) =
        layers.pick(|row| row.branch_prefix.as_ref(), &default.branch_prefix);
    let (branch_instructions, branch_instructions_source) = layers.pick(
        |row| row.branch_instructions.as_ref(),
        &default.branch_instructions,
    );
    let (delete_with_deleted, delete_with_deleted_source) = layers.pick(
        |row| row.delete_with_deleted.as_ref(),
        &default.delete_with_deleted,
    );
    let (delete_merged, delete_merged_source) =
        layers.pick(|row| row.delete_merged.as_ref(), &default.delete_merged);
    let default_inactive = default
        .inactive_days
        .map_or(InactiveDays::Off, InactiveDays::Days);
    let (inactive_days, inactive_days_source) =
        layers.pick(|row| row.inactive_days.as_ref(), &default_inactive);
    let (delete_merged_branches, delete_merged_branches_source) = layers.pick(
        |row| row.delete_merged_branches.as_ref(),
        &default.delete_merged_branches,
    );
    let (dry_run, dry_run_source) = layers.pick(|row| row.dry_run.as_ref(), &default.dry_run);
    ResolvedWorktreeSettings {
        settings: WorktreeSettings {
            location,
            start_from_remote,
            submodules,
            sparse_patterns_path,
            fast_clone,
            prepare_while_typing,
            branch_naming,
            branch_prefix,
            branch_instructions,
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
            sparse_patterns_path: sparse_patterns_path_source,
            fast_clone: fast_clone_source,
            prepare_while_typing: prepare_while_typing_source,
            branch_naming: branch_naming_source,
            branch_prefix: branch_prefix_source,
            branch_instructions: branch_instructions_source,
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
    fn a_sparse_pattern_file_stays_inside_the_repository() {
        for (given, kept) in [
            ("", ""),
            (" .sparse-checkout ", ".sparse-checkout"),
            ("./config//sparse/ui.txt", "config/sparse/ui.txt"),
            ("..patterns", "..patterns"),
        ] {
            assert_eq!(check_sparse_patterns_path(given).as_deref(), Ok(kept));
        }
        for refused in [
            "/etc/passwd",
            "~/patterns",
            "~",
            "C:/patterns",
            "\\\\host\\share",
            "..",
            "../patterns",
            "a/../../b",
            "a/..",
            "a\\..\\b",
            ".",
            "a\nb",
        ] {
            let patch = WorktreeSettingsPatch {
                sparse_patterns_path: Patch::Set(refused.to_owned()),
                ..WorktreeSettingsPatch::default()
            };
            assert!(patch.normalized().is_err(), "{refused:?}");
        }
    }

    #[test]
    fn a_repository_can_turn_an_inherited_sparse_checkout_off() {
        let row = |path: &str| WorktreeOverrides {
            sparse_patterns_path: Some(path.to_owned()),
            ..WorktreeOverrides::default()
        };
        let (own, global) = (row(""), row(".sparse"));
        let resolved = resolve_worktree_settings(
            WorktreeLayers {
                repository: Some(&own),
                project: None,
                global: &global,
                file: ProjectWorktreeDefaults::default(),
            },
            &WorktreeSettings::default(),
        );
        assert_eq!(resolved.settings.sparse_patterns_path, "");
        assert_eq!(
            resolved.sources.sparse_patterns_path,
            SettingSource::Repository
        );
    }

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

        let project = WorktreeOverrides {
            branch_prefix: Some("p/".to_owned()),
            submodules: Some(Submodules::Top),
            ..WorktreeOverrides::default()
        };
        let layers = |repository, project| WorktreeLayers {
            repository,
            project,
            global: &global,
            file: ProjectWorktreeDefaults::default(),
        };

        let global_only = resolve_worktree_settings(layers(None, None), &default);
        assert_eq!(global_only.settings.branch_prefix, "g/");
        assert_eq!(global_only.sources.branch_prefix, SettingSource::Global);
        assert_eq!(global_only.settings.inactive_days, Some(30));
        assert_eq!(global_only.sources.location, SettingSource::Default);
        assert_eq!(global_only.settings.location, default.location);

        let resolved = resolve_worktree_settings(layers(Some(&repo), Some(&project)), &default);
        assert_eq!(resolved.settings.branch_prefix, "r/");
        assert_eq!(resolved.sources.branch_prefix, SettingSource::Repository);
        // The repository turned a global setting off explicitly.
        assert_eq!(resolved.settings.inactive_days, None);
        assert_eq!(resolved.sources.inactive_days, SettingSource::Repository);
        // A field the repository leaves NULL falls back to its project's value.
        assert_eq!(resolved.settings.submodules, Submodules::Top);
        assert_eq!(resolved.sources.submodules, SettingSource::Project);
        // One neither sets falls back to the global value.
        assert!(resolved.settings.dry_run);
        assert_eq!(resolved.sources.dry_run, SettingSource::Global);
        // And one nobody set falls back to the default.
        assert!(resolved.settings.start_from_remote);
        assert_eq!(resolved.sources.start_from_remote, SettingSource::Default);

        // The project's own view, and a repository that sets nothing.
        let project_only = resolve_worktree_settings(layers(None, Some(&project)), &default);
        assert_eq!(project_only.settings.branch_prefix, "p/");
        assert_eq!(project_only.sources.branch_prefix, SettingSource::Project);
        assert_eq!(project_only.settings.inactive_days, Some(30));
        assert_eq!(project_only.sources.inactive_days, SettingSource::Global);
        let none = WorktreeOverrides::default();
        assert_eq!(
            resolve_worktree_settings(layers(Some(&none), Some(&project)), &default),
            project_only
        );
    }

    fn global_row(global: &WorktreeOverrides) -> WorktreeLayers<'_> {
        WorktreeLayers {
            repository: None,
            project: None,
            global,
            file: ProjectWorktreeDefaults::default(),
        }
    }

    #[test]
    fn the_project_file_comes_after_both_rows_and_before_the_default() {
        let default = WorktreeSettings::default();
        let none = WorktreeOverrides::default();
        let file = ProjectWorktreeDefaults {
            start_from_remote: Some(false),
            submodules: Some(Submodules::Top),
        };
        let row = |submodules| WorktreeOverrides {
            start_from_remote: Some(true),
            submodules: Some(submodules),
            ..WorktreeOverrides::default()
        };
        let (global, repo) = (row(Submodules::Recursive), row(Submodules::None));
        let project = row(Submodules::Top);
        let resolved = |repository, project, global, file| {
            let layers = WorktreeLayers {
                repository: Some(repository),
                project: Some(project),
                global,
                file,
            };
            let ResolvedWorktreeSettings { settings, sources } =
                resolve_worktree_settings(layers, &default);
            assert_eq!(sources.start_from_remote, sources.submodules);
            (
                settings.start_from_remote,
                settings.submodules,
                sources.submodules,
            )
        };
        assert_eq!(
            resolved(&repo, &project, &global, file),
            (true, Submodules::None, SettingSource::Repository)
        );
        assert_eq!(
            resolved(&none, &project, &global, file),
            (true, Submodules::Top, SettingSource::Project)
        );
        assert_eq!(
            resolved(&none, &none, &global, file),
            (true, Submodules::Recursive, SettingSource::Global)
        );
        assert_eq!(
            resolved(&none, &none, &none, file),
            (false, Submodules::Top, SettingSource::ProjectFile)
        );
        // Each value falls through on its own, and nothing set is what it was before the file.
        let one = ProjectWorktreeDefaults {
            submodules: None,
            ..file
        };
        let partly = WorktreeLayers {
            file: one,
            ..global_row(&none)
        };
        let partly = resolve_worktree_settings(partly, &default);
        assert_eq!(partly.sources.start_from_remote, SettingSource::ProjectFile);
        assert_eq!(partly.sources.submodules, SettingSource::Default);
        let plain = resolve_worktree_settings(global_row(&none), &default);
        assert_eq!(plain.settings, default);
        assert_eq!(plain.sources.submodules, SettingSource::Default);
    }

    #[test]
    fn an_empty_prefix_is_a_value_not_an_inherit() {
        let default = WorktreeSettings::default();
        let global = WorktreeOverrides {
            branch_prefix: Some(String::new()),
            ..WorktreeOverrides::default()
        };
        let resolved = resolve_worktree_settings(global_row(&global), &default);
        assert_eq!(resolved.settings.branch_prefix, "");
        assert_eq!(resolved.sources.branch_prefix, SettingSource::Global);
    }

    #[test]
    fn the_flag_replaces_the_default_but_not_a_stored_value() {
        let default = WorktreeSettings::built_in("/flag/root");
        let none = WorktreeOverrides::default();
        let resolved = resolve_worktree_settings(global_row(&none), &default);
        assert_eq!(resolved.settings.location.as_deref(), Some("/flag/root"));
        let stored = WorktreeOverrides {
            location: Some("/saved".to_owned()),
            ..WorktreeOverrides::default()
        };
        let resolved = resolve_worktree_settings(global_row(&stored), &default);
        assert_eq!(resolved.settings.location.as_deref(), Some("/saved"));
    }

    #[test]
    fn a_threads_branch_takes_a_prefix_only_once_one_is_set() {
        let chat = ChatId::new_v7();
        let id8 = chat.to_string()[..8].to_owned();
        let named = |prefix: Option<&str>| {
            let global = WorktreeOverrides {
                branch_prefix: prefix.map(str::to_owned),
                ..WorktreeOverrides::default()
            };
            resolve_worktree_settings(global_row(&global), &WorktreeSettings::default())
                .thread_branch(chat)
        };
        assert_eq!(named(None), format!("chat/{id8}"));
        assert_eq!(named(Some("team/")), format!("team/{id8}"));
        // Setting the loop's own default counts as setting one.
        assert_eq!(named(Some("ot/")), format!("ot/{id8}"));
        assert_eq!(named(Some("")), format!("chat-{id8}"));
    }

    #[test]
    fn branch_instructions_are_trimmed_and_limited_and_blank_ones_inherit() {
        let normal = |text: String| {
            WorktreeSettingsPatch {
                branch_instructions: Patch::Set(text),
                ..WorktreeSettingsPatch::default()
            }
            .normalized()
            .map(|patch| patch.branch_instructions)
        };
        assert_eq!(normal(" a ".into()), Ok(Patch::Set("a".to_owned())));
        assert_eq!(normal("  ".into()), Ok(Patch::Clear));
        assert!(normal("é".repeat(BRANCH_INSTRUCTIONS_MAX)).is_ok());
        assert_eq!(
            normal("é".repeat(BRANCH_INSTRUCTIONS_MAX + 1)),
            Err(WorktreeSettingsError::BranchInstructions(501))
        );
        let mut settings = WorktreeSettings {
            branch_naming: BranchNaming::Custom,
            ..WorktreeSettings::default()
        };
        assert!(!settings.asks_for_branch_name(), "nothing to follow yet");
        settings.branch_instructions = "start with my name".to_owned();
        assert!(settings.asks_for_branch_name());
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
        let project = ProjectId::new_v7();
        assert_eq!(
            serde_json::to_string(&SettingsScope::Project(project))?,
            format!(r#"{{"kind":"project","id":"{project}"}}"#)
        );
        Ok(())
    }
}
