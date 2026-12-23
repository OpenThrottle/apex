//! The offline cache (ADR-16): what the screens last loaded, kept in one JSON file in a directory
//! the caller supplies, loaded at startup and shown stale until the daemon answers.
//!
//! It stores each screen's loaded data (the plans list's first page and counts, the projects and
//! repositories, plan details, run screens with
//! their log tail and output cursor, the chat list, the conversations last opened and the Issues
//! list's last listings) and the
//! status-event cursor, not rendered views: the views
//! are derived, so a restored screen behaves exactly like a loaded one, filters and all.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::catalog::CatalogSnapshot;
use crate::chat_list::ChatListSnapshot;
use crate::conversation::ConversationSnapshot;
use crate::detail::DetailSnapshot;
use crate::issues::IssuesSnapshot;
use crate::plans::PlansSnapshot;
use crate::run_screen::RunSnapshot;

/// Bump when the stored shape changes: an older file is ignored, not misread.
pub const VERSION: u32 = 5;

/// The cache file's name inside the cache directory.
pub const FILE: &str = "app-cache.json";

/// How many plans' details (and run screens) are kept, most recently used first.
pub const MAX_PLANS: usize = 25;

/// How many conversations are kept, most recently opened first.
pub const MAX_CHATS: usize = 10;

/// A cache older than this does not vouch for its event cursor: the daemon may no longer hold the
/// events since then, so the app subscribes from now and reloads everything instead.
pub const CURSOR_MAX_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Everything the cache holds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CacheData {
    pub version: u32,
    /// Unix milliseconds when it was written.
    pub saved_at: i64,
    /// The last status event seen: where to resume the event stream.
    pub cursor: Option<i64>,
    /// The plans list's first page, with its filter and the per-status counts.
    pub plans: PlansSnapshot,
    /// The projects and repositories (ADR-25). Avatar images are files beside this one
    /// (`avatars/`, see [`crate::avatars`]), keyed by (project id, version).
    pub catalog: CatalogSnapshot,
    /// The worktree settings of each scope seen (OT plan 4ae66d2c), shown read-only offline. Absent in a
    /// cache written before they were kept.
    #[serde(default)]
    pub worktree_settings: Vec<ot_client::WorktreeSettingsState>,
    pub details: Vec<DetailSnapshot>,
    pub runs: Vec<RunSnapshot>,
    /// The chat sidebar's first rows (ADR-24).
    #[serde(default)]
    pub chats: ChatListSnapshot,
    /// The conversations last opened, most recent first.
    #[serde(default)]
    pub conversations: Vec<ConversationSnapshot>,
    /// The Issues list's last listing of each repository and tab, with the counts and linked work
    /// read beside it.
    #[serde(default)]
    pub issues: IssuesSnapshot,
    /// The Pull requests list as last fetched and the pull requests opened (mobile review, plan
    /// 01a2a1b0), each with the time it was fetched.
    #[serde(default)]
    pub pull_requests: crate::pull_request_offline::PullRequestsSnapshot,
}

impl CacheData {
    /// The cursor to resume from, unless the cache is too old to trust it.
    #[must_use]
    pub fn usable_cursor(&self, now_ms: i64) -> Option<i64> {
        (now_ms.saturating_sub(self.saved_at) <= CURSOR_MAX_AGE_MS)
            .then_some(self.cursor)
            .flatten()
    }
}

/// Read the cache in `dir`. A missing, unreadable or older-version file is no cache.
#[must_use]
pub fn load(dir: &Path) -> Option<CacheData> {
    let bytes = std::fs::read(dir.join(FILE)).ok()?;
    let data: CacheData = serde_json::from_slice(&bytes).ok()?;
    (data.version == VERSION).then_some(data)
}

/// Write the cache to `dir` (created if missing), atomically: a crash leaves the old file.
pub fn save(dir: &Path, data: &CacheData) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&temp, serde_json::to_vec(data).map_err(io::Error::other)?)?;
    std::fs::rename(&temp, dir.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_cache_loads_back() -> anyhow::Result<()> {
        let dir = tempdir()?;
        let data = CacheData {
            version: VERSION,
            saved_at: 5,
            cursor: Some(9),
            ..CacheData::default()
        };
        save(&dir, &data)?;
        assert_eq!(load(&dir), Some(data));
        Ok(())
    }

    #[test]
    fn junk_a_missing_file_and_another_version_are_no_cache() -> anyhow::Result<()> {
        let dir = tempdir()?;
        assert_eq!(load(&dir), None);
        std::fs::write(dir.join(FILE), b"not json")?;
        assert_eq!(load(&dir), None);
        save(
            &dir,
            &CacheData {
                version: VERSION + 1,
                ..CacheData::default()
            },
        )?;
        assert_eq!(load(&dir), None);
        Ok(())
    }

    #[test]
    fn an_old_cache_does_not_vouch_for_its_cursor() {
        let data = CacheData {
            version: VERSION,
            saved_at: 1_000,
            cursor: Some(7),
            ..CacheData::default()
        };
        assert_eq!(data.usable_cursor(1_000 + CURSOR_MAX_AGE_MS), Some(7));
        assert_eq!(data.usable_cursor(1_001 + CURSOR_MAX_AGE_MS), None);
    }

    fn tempdir() -> anyhow::Result<std::path::PathBuf> {
        let dir = std::env::temp_dir().join(format!("ot-cache-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }
}
