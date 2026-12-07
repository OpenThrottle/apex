//! A project's folders (plan a2a61f62, extends ADR-24): a `root` folder is scanned for git
//! repositories, an `external` folder is itself one repository.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{ProjectFolderId, ProjectId, StatusParseError, UnixMillis};

/// The most folders one project may hold.
pub const PROJECT_FOLDER_CAP: usize = 128;

/// The most repositories one project may have linked, by hand or through its folders.
pub const PROJECT_REPOSITORY_CAP: usize = 128;

/// How a folder is used. The daemon decides it: a folder that is itself a git repository is
/// `External`, any other is a `Root`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectFolderKind {
    /// Scanned for the git repositories inside it.
    Root,
    /// A single repository kept wherever it lives; never scanned.
    External,
}

impl ProjectFolderKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::External => "external",
        }
    }
}

impl fmt::Display for ProjectFolderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProjectFolderKind {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "root" => Ok(Self::Root),
            "external" => Ok(Self::External),
            other => Err(StatusParseError::new(other.to_owned())),
        }
    }
}

/// A folder of a project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFolder {
    pub id: ProjectFolderId,
    pub project_id: ProjectId,
    /// Absolute and normalized (see [`crate::normalize_path`]); unique within the project.
    pub path: String,
    pub kind: ProjectFolderKind,
    pub created_at: UnixMillis,
    /// Derived, never stored: the folder is not on disk when the daemon listed it.
    #[serde(default)]
    pub missing: bool,
}

/// What one pass over a project folder found (OT plan a2a61f62): `project.rescanFolders` returns one
/// per folder, and `project.addFolder` runs the same pass on a new root. Counts are of what
/// changed in this pass, so a pass that finds nothing new is all zeros.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryReport {
    pub folder_id: Option<ProjectFolderId>,
    /// The folder, as stored.
    pub path: String,
    /// Repositories (submodules included) whose checkout was registered by this pass.
    pub registered: u32,
    /// Repositories linked to the project through the folder by this pass.
    pub linked: u32,
    /// Repositories found past the project's repository cap, so not linked.
    pub skipped_over_cap: u32,
    /// Checkouts found gone from disk and marked missing.
    pub missing: u32,
    /// Checkouts that were missing and whose folder is back.
    pub recovered: u32,
    /// Children left unexamined because the scan hit its cap on children.
    pub unexamined: u32,
    /// Children that looked like a clone still in progress, to look at again shortly.
    pub pending: u32,
    /// Per-child failures and timeouts, as text. Never fatal to the pass.
    pub warnings: Vec<String>,
}

impl DiscoveryReport {
    /// Whether the pass changed anything a client shows.
    #[must_use]
    pub const fn changed(&self) -> bool {
        self.registered + self.linked + self.missing + self.recovered > 0
    }
}

/// Why `project.importWorkspace` did not add a folder of a `.code-workspace` file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RefusedFolderReason {
    /// The path does not exist.
    Missing,
    /// The path is not a folder.
    NotAFolder,
    /// The folder is not itself a git repository (its own toplevel).
    NotARepository,
    /// A root folder of the project already covers the repository: discovery finds it one level
    /// below the root, so adding it again would only make a second, external folder.
    CoveredByRoot,
    /// The project already holds as many folders as it may.
    FolderCap,
    /// The project already has as many repositories linked as it may.
    RepositoryCap,
    /// An entry otd cannot use, such as a remote (non `file://`) uri.
    Unsupported,
    /// Anything else; the detail says what.
    Failed,
}

/// One folder of a `.code-workspace` file that was not added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefusedFolder {
    /// The entry as the file gave it, resolved against the file's folder when it was relative.
    pub path: String,
    pub reason: RefusedFolderReason,
    pub detail: Option<String>,
}

/// What `project.importWorkspace` did (OT plan a2a61f62): the folders now part of the project
/// (added, or already there) and the entries it refused, each with why, both in file order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceImport {
    pub added: Vec<ProjectFolder>,
    pub refused: Vec<RefusedFolder>,
}
