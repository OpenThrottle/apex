//! Wire types for the skills a repository's runs can load: what discovery finds on disk and one
//! skill's folder, read-only (plan 01a23a7f's repository skills).

use ot_domain::{RepositoryId, SkillRepositoryOverride, UnixMillis};
use serde::{Deserialize, Serialize};

/// The most files `repository.readSkill` lists for one skill folder.
pub const SKILL_FILES_MAX: usize = 200;
/// How deep below the skill folder `repository.readSkill` lists.
pub const SKILL_DEPTH_MAX: usize = 6;
/// The largest file `repository.readSkill` returns the text of; a bigger one is `tooLarge`.
pub const SKILL_FILE_MAX_BYTES: u64 = 512 * 1024;

/// Where discovery found a skill, in the order a duplicate is resolved (first wins).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SkillSource {
    /// A checkout's skill folders: for `repository.skills`, the primary checkout's
    /// `.claude/skills` and `.agents/skills`; for `skills.available`, the driver's folders in each
    /// of the chat's checkouts.
    Repository,
    /// The user's home: `~/.claude/skills` and `~/.agents/skills` for `repository.skills`, the
    /// driver's home folders for `skills.available`.
    Mac,
    /// An installed Claude Code plugin's `skills/` folder.
    Plugin,
}

/// One skill discovery found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredSkill {
    /// The frontmatter `name` (the folder's name without one); a plugin's skill is
    /// `plugin:skill`.
    pub name: String,
    /// Whether `name` is a valid skill name. A skill whose name is not cannot take an override.
    pub valid_name: bool,
    pub description: Option<String>,
    pub source: SkillSource,
    /// The skill's folder, absolute, as discovery reached it (a symlink is not resolved).
    pub path: String,
    /// Its `SKILL.md`, absolute.
    pub skill_file: String,
    /// The plugin's name for a [`SkillSource::Plugin`] skill.
    pub plugin: Option<String>,
}

/// What `repository.skills` returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositorySkills {
    pub skills: Vec<DiscoveredSkill>,
    pub scanned_at: UnixMillis,
}

/// One file below a skill's folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillFileEntry {
    /// Relative to the skill's folder, with `/`.
    pub path: String,
    pub bytes: u64,
    /// Lines of a text file; none for a binary or oversized one.
    pub lines: Option<u32>,
}

/// One frontmatter field of `SKILL.md`, in file order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillFrontmatterField {
    pub key: String,
    pub value: String,
}

/// What one requested file holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SkillFileBody {
    Text {
        text: String,
    },
    /// Over [`SKILL_FILE_MAX_BYTES`]: only its size is known.
    TooLarge,
    /// Not UTF-8 text (a NUL byte or invalid UTF-8): its bytes are never sent.
    NotPreviewable,
}

/// One file of a skill, with its text when it can be previewed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillFileContent {
    /// Relative to the skill's folder.
    pub path: String,
    pub bytes: u64,
    pub lines: Option<u32>,
    pub body: SkillFileBody,
}

/// What `repository.readSkill` returns: a skill's files and one of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillFolder {
    /// The folder, as `repository.skills` returned it.
    pub path: String,
    /// `SKILL.md` first, then the others by path; at most [`SKILL_FILES_MAX`].
    pub files: Vec<SkillFileEntry>,
    /// More files exist than `files` lists.
    pub truncated: bool,
    /// Every frontmatter field of `SKILL.md`.
    pub frontmatter: Vec<SkillFrontmatterField>,
    pub file: SkillFileContent,
}

/// One skill a chat's agent can run as a `/` command (`skills.available`). The composer sends it
/// as the literal text `/slug args`; the agent CLI expands it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillEntry {
    /// The frontmatter `name` (the folder's name without one); a Claude Code plugin's skill is
    /// `plugin:skill`.
    pub slug: String,
    /// The frontmatter `description`, if any.
    pub description: Option<String>,
    /// Where it was found: [`SkillSource::Repository`] for one of the chat's checkouts.
    pub source: SkillSource,
}

/// What `skills.catalog` returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillCatalog {
    /// By name.
    pub skills: Vec<CatalogSkill>,
    pub scanned_at: UnixMillis,
}

/// One skill on this Mac: every copy of it under one name, and its visibility.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogSkill {
    /// As [`DiscoveredSkill::name`].
    pub name: String,
    /// As [`DiscoveredSkill::valid_name`].
    pub valid_name: bool,
    /// The first copy's that has one.
    pub description: Option<String>,
    /// Every folder that holds it: repositories' first, then the home's, then plugins'.
    pub copies: Vec<SkillCopy>,
    /// The repositories that carry it: those whose own skill folders hold a copy.
    pub repository_ids: Vec<RepositoryId>,
    /// Whether the copies' files differ, in their paths or their contents.
    pub differs: bool,
    /// Whether Settings hides it from every run.
    pub hidden_globally: bool,
    /// The repositories that override `hidden_globally`.
    pub repository_overrides: Vec<SkillRepositoryOverride>,
}

/// One folder a catalog skill was found in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillCopy {
    pub source: SkillSource,
    /// The repository whose primary checkout holds it, or that a project's plugin is installed
    /// for. None in the user's home or a plugin installed for the user.
    pub repository_id: Option<RepositoryId>,
    /// The plugin's name for a [`SkillSource::Plugin`] copy.
    pub plugin: Option<String>,
    /// The folder, absolute, as [`DiscoveredSkill::path`].
    pub path: String,
    /// `SKILL.md` first, then the others by path; at most [`SKILL_FILES_MAX`].
    pub files: Vec<SkillFileEntry>,
    /// More files exist than `files` lists.
    pub truncated: bool,
}
