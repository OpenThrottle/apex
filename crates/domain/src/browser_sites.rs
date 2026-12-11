//! The sites a repository's loop runs may open in the signed-in browser (plan 01a2631d): the list
//! in its committed `.openthrottle/browser.json`, and whether the user approved it. Reading the
//! file is `ot-git`'s; these are the shapes that cross the API.

use serde::{Deserialize, Serialize};

use crate::RepositoryId;

/// The `kind` an approval of the site list has in `worktree_command_approvals`.
pub const BROWSER_SITES_APPROVAL_KIND: &str = "browserSites";

/// The file's list, as it reads now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSiteList {
    /// Normalized hosts, in the file's order; each also allows its subdomains. Never empty.
    pub sites: Vec<String>,
    /// What an approval is keyed on: the hash of `sites`, in order.
    pub hash: String,
    /// Whether the user has approved exactly this list for this repository.
    pub approved: bool,
}

/// A repository's browser sites, read from its primary checkout now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSites {
    pub repository_id: RepositoryId,
    /// `None` when there is no file, it names no site, or it is unusable (see `file_error`).
    pub list: Option<BrowserSiteList>,
    /// Why the file cannot be used.
    pub file_error: Option<String>,
}
