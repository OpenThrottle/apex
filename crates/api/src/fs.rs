//! Wire types for `fs.listDirectories`: a read-only folder browser over the daemon's own
//! filesystem, so a phone or other remote client can pick a folder on the host.

use ot_domain::RepositoryId;
use serde::{Deserialize, Serialize};

/// The most child directories one `fs.listDirectories` call returns; a larger folder sets
/// [`DirectoryListing::truncated`].
pub const LIST_DIRECTORIES_MAX: usize = 1000;

/// One child directory of a listed folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryEntry {
    /// The folder's name.
    pub name: String,
    /// The absolute path (the listed path joined with `name`; a symlink keeps its own path).
    pub path: String,
    /// The name starts with a dot.
    pub hidden: bool,
    /// It holds a `.git` file or folder.
    pub is_git_repository: bool,
    /// It is a symbolic link to a directory. It is listed and flagged, never expanded here:
    /// each call lists exactly one level, so a link cannot make a loop.
    pub is_symlink: bool,
    /// The repository one of whose checkouts is registered at this path (a symlink is compared
    /// by its target).
    pub registered_repository_id: Option<RepositoryId>,
    /// Why the daemon could not look inside this folder (for example permission denied); the
    /// other fields beyond `name`, `path`, `hidden` and `is_symlink` are then not known.
    pub error: Option<String>,
}

/// What `fs.listDirectories` returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryListing {
    /// The folder listed, absolute with symlinks resolved.
    pub path: String,
    /// Its parent; `None` at the filesystem root.
    pub parent: Option<String>,
    /// Child directories only, sorted by name ignoring case.
    pub entries: Vec<DirectoryEntry>,
    /// There were more than [`LIST_DIRECTORIES_MAX`] child directories; the first ones by name
    /// are listed.
    pub truncated: bool,
}
