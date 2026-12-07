//! What the Issues list remembers between launches: the last repository and, per repository, its
//! tab, grouping and sort. A small typed file beside the offline cache (`issues-prefs.json`),
//! read by the driver at startup and written by it when the screen asks
//! (`Effect::SaveIssuesPrefs`), so the model stays pure. The filter box's text and the filter
//! buttons are never kept: a new launch starts with no filter.

use std::io;
use std::path::Path;

use ot_client::domain::{IssueSort, RepositoryId};
use serde::{Deserialize, Serialize};

use crate::issues::{IssueGroupBy, IssueTab};

/// The file's name inside the cache directory.
pub const FILE: &str = "issues-prefs.json";

/// Bump when the stored shape changes: an older file is ignored.
pub const VERSION: u32 = 1;

/// How many repositories' views are kept, most recently used first.
pub const MAX_REPOSITORIES: usize = 50;

/// One repository's view of its list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryView {
    pub repository_id: RepositoryId,
    pub tab: IssueTab,
    pub group_by: IssueGroupBy,
    pub sort: IssueSort,
}

/// The remembered view.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuesPrefs {
    pub version: u32,
    /// The repository the list showed last: the next launch opens on it.
    #[serde(default)]
    pub last_repository: Option<RepositoryId>,
    #[serde(default)]
    pub repositories: Vec<RepositoryView>,
}

impl IssuesPrefs {
    /// The view remembered for `repository_id`.
    #[must_use]
    pub fn view(&self, repository_id: RepositoryId) -> Option<RepositoryView> {
        self.repositories
            .iter()
            .find(|v| v.repository_id == repository_id)
            .copied()
    }

    /// Remember `view` and make its repository the last one. Returns whether anything changed.
    pub fn remember(&mut self, view: RepositoryView) -> bool {
        let before = self.clone();
        self.version = VERSION;
        self.last_repository = Some(view.repository_id);
        match self
            .repositories
            .iter_mut()
            .find(|v| v.repository_id == view.repository_id)
        {
            Some(slot) => *slot = view,
            None => {
                self.repositories.insert(0, view);
                self.repositories.truncate(MAX_REPOSITORIES);
            }
        }
        *self != before
    }
}

/// Read the prefs in `dir`. A missing, unreadable or older-version file is no prefs.
#[must_use]
pub fn load(dir: &Path) -> IssuesPrefs {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<IssuesPrefs>(&bytes).ok())
        .filter(|prefs| prefs.version == VERSION)
        .unwrap_or_default()
}

/// Write the prefs to `dir` (created if missing), atomically.
pub fn save(dir: &Path, prefs: &IssuesPrefs) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&temp, serde_json::to_vec(prefs).map_err(io::Error::other)?)?;
    std::fs::rename(&temp, dir.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ot-issues-prefs-{}", uuid::Uuid::now_v7()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn view(id: RepositoryId, tab: IssueTab) -> RepositoryView {
        RepositoryView {
            repository_id: id,
            tab,
            group_by: IssueGroupBy::Priority,
            sort: IssueSort::Created,
        }
    }

    #[test]
    fn a_remembered_view_survives_a_save_and_junk_is_no_prefs() {
        let dir = tempdir();
        assert_eq!(load(&dir), IssuesPrefs::default());
        let (a, b) = (RepositoryId::new_v7(), RepositoryId::new_v7());
        let mut prefs = IssuesPrefs::default();
        assert!(prefs.remember(view(a, IssueTab::Closed)));
        assert!(prefs.remember(view(b, IssueTab::Assigned)));
        assert!(
            !prefs.remember(view(b, IssueTab::Assigned)),
            "nothing changed"
        );
        assert!(prefs.remember(view(a, IssueTab::All)));
        assert_eq!(prefs.last_repository, Some(a));
        assert!(save(&dir, &prefs).is_ok());
        assert_eq!(load(&dir), prefs);
        assert_eq!(load(&dir).view(b).map(|v| v.tab), Some(IssueTab::Assigned));
        assert!(std::fs::write(dir.join(FILE), b"not json").is_ok());
        assert_eq!(load(&dir), IssuesPrefs::default());
    }
}
