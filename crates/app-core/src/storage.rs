//! Settings › Storage (OT plan 01a2a1c2): what the database, snapshots, attachments and
//! automation-run worktrees take, and Reclaim, which prunes, checkpoints and vacuums the database.
//!
//! [`retention`] holds how long logs and recordings are kept.
//!
//! The daemon refuses Reclaim while a turn or run is active; its reason is shown as it comes.

mod retention;

pub use retention::Event as RetentionEvent;
pub use retention::{RetentionConfirmView, RetentionKind, RetentionRowView};

use ot_client::{StorageReclaimed, StorageUsage};

use crate::automation_worktrees::format_bytes;
use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::toasts::Toast;

/// What can happen to the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Settings › Storage was opened.
    Opened,
    /// "Refresh".
    Refresh,
    /// "Reclaim".
    Reclaim,
    Loaded(StorageUsage),
    LoadFailed(ClientFailure),
    Reclaimed(StorageReclaimed),
    ReclaimFailed(ClientFailure),
    /// How long logs and recordings are kept.
    Retention(retention::Event),
}

/// One line of the sizes table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageRowView {
    pub label: String,
    pub detail: String,
    pub size: String,
}

/// The page, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageView {
    pub rows: Vec<StorageRowView>,
    /// Reading the sizes, which measures worktrees and can take a moment.
    pub loading: bool,
    /// "Reclaim", or "Reclaiming…" while it runs.
    pub reclaim_label: String,
    pub reclaiming: bool,
    /// Why Reclaim cannot be pressed or just failed.
    pub notice: Option<String>,
    pub can_reclaim: bool,
    /// "Last Reclaim freed 12.4 MB".
    pub last_result: Option<String>,
    /// How long logs and recordings are kept; empty until the sizes are read, and on an older otd.
    pub retention: Vec<RetentionRowView>,
    /// The dialog before something is kept for less long.
    pub confirm: Option<RetentionConfirmView>,
}

#[derive(Debug, Default)]
pub struct Storage {
    usage: Option<StorageUsage>,
    loading: bool,
    reclaiming: bool,
    error: Option<String>,
    last: Option<StorageReclaimed>,
    online: bool,
    retention: retention::Retention,
}

impl Storage {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Retention(event) => {
                let current = self.usage.and_then(|usage| usage.retention);
                self.retention.update(event, current, self.online)
            }
            Event::Opened | Event::Refresh => {
                if !self.online {
                    return Vec::new();
                }
                self.loading = true;
                vec![Effect::LoadStorage]
            }
            Event::Reclaim => {
                if !self.online || self.reclaiming {
                    return Vec::new();
                }
                self.reclaiming = true;
                self.error = None;
                vec![Effect::ReclaimStorage]
            }
            Event::Loaded(usage) => {
                self.loading = false;
                self.usage = Some(usage);
                Vec::new()
            }
            Event::LoadFailed(failure) => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::Reclaimed(done) => {
                self.reclaiming = false;
                self.error = None;
                self.last = Some(done);
                self.loading = true;
                vec![
                    Effect::Toast(Toast::success(format!(
                        "Freed {}",
                        format_bytes(done.freed())
                    ))),
                    Effect::LoadStorage,
                ]
            }
            Event::ReclaimFailed(failure) => {
                self.reclaiming = false;
                self.error = failure.display();
                vec![Effect::Toast(Toast::error_from(
                    "Could not reclaim space",
                    &failure,
                ))]
            }
        }
    }

    /// The page. `local`: the app runs on the daemon's own machine, which is where how long files
    /// are kept can be changed.
    #[must_use]
    pub fn view(&self, local: bool) -> StorageView {
        let usage = self.usage.unwrap_or_default();
        let worktrees = if usage.worktrees_capped {
            format!("at least {}", format_bytes(usage.worktree_bytes))
        } else {
            format_bytes(usage.worktree_bytes)
        };
        let rows = if self.usage.is_some() {
            vec![
                StorageRowView {
                    label: "Database".to_owned(),
                    detail: format!(
                        "{} of it is free space Reclaim gives back ({}%).",
                        format_bytes(usage.free_bytes),
                        usage.free_percent()
                    ),
                    size: format_bytes(usage.database_bytes),
                },
                StorageRowView {
                    label: "Write-ahead log".to_owned(),
                    detail: "Recent writes not yet folded into the database.".to_owned(),
                    size: format_bytes(usage.wal_bytes),
                },
                StorageRowView {
                    label: "Turn snapshots".to_owned(),
                    detail: format!("{} kept, 50 per thread.", usage.snapshot_count),
                    size: format_bytes(usage.snapshot_bytes),
                },
                StorageRowView {
                    label: "Attachments".to_owned(),
                    detail: "Files attached to threads.".to_owned(),
                    size: format_bytes(usage.attachment_bytes),
                },
                StorageRowView {
                    label: "Logs".to_owned(),
                    detail: "The daemon's own log files.".to_owned(),
                    size: format_bytes(usage.log_bytes),
                },
                StorageRowView {
                    label: "Recordings".to_owned(),
                    detail: "Screen recordings made in the Browser pane.".to_owned(),
                    size: format_bytes(usage.capture_bytes),
                },
                StorageRowView {
                    label: "Automation-run worktrees".to_owned(),
                    detail: "Remove them in Settings › Automations.".to_owned(),
                    size: worktrees,
                },
                StorageRowView {
                    label: "Fast worktree clone cache".to_owned(),
                    detail:
                        "Checkouts new worktrees are cloned from. Removed after 30 days unused."
                            .to_owned(),
                    size: format_bytes(usage.worktree_cache_bytes),
                },
            ]
        } else {
            Vec::new()
        };
        let notice = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else {
            self.error.clone()
        };
        StorageView {
            retention: self.retention.rows(
                self.usage.and_then(|usage| usage.retention),
                self.online,
                local,
            ),
            confirm: self.retention.confirm(),
            rows,
            loading: self.loading,
            reclaim_label: if self.reclaiming {
                "Reclaiming…".to_owned()
            } else {
                "Reclaim".to_owned()
            },
            reclaiming: self.reclaiming,
            notice,
            can_reclaim: self.online && !self.reclaiming,
            last_result: self
                .last
                .map(|done| format!("Last Reclaim freed {}.", format_bytes(done.freed()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reclaim_asks_once_and_toasts_the_bytes_freed() {
        let mut page = Storage::new();
        page.set_online(true);
        assert_eq!(page.update(Event::Reclaim), [Effect::ReclaimStorage]);
        assert!(page.update(Event::Reclaim).is_empty());
        assert!(page.view(true).reclaiming);
        let done = StorageReclaimed {
            bytes_before: 3_000_000,
            bytes_after: 1_000_000,
            ..StorageReclaimed::default()
        };
        let effects = page.update(Event::Reclaimed(done));
        assert_eq!(effects.len(), 2);
        assert_eq!(effects[1], Effect::LoadStorage);
        assert_eq!(
            page.view(true).last_result.as_deref(),
            Some("Last Reclaim freed 1.9 MB.")
        );
    }

    #[test]
    fn the_clone_cache_has_its_own_line() {
        let mut page = Storage::new();
        page.update(Event::Loaded(StorageUsage {
            worktree_cache_bytes: 1_000_000,
            ..StorageUsage::default()
        }));
        let rows = page.view(true).rows;
        let row = rows.last().expect("a row");
        assert_eq!(row.label, "Fast worktree clone cache");
        assert_eq!(row.size, format_bytes(1_000_000));
    }

    #[test]
    fn logs_and_recordings_have_a_line_each() {
        let mut page = Storage::new();
        page.update(Event::Loaded(StorageUsage {
            log_bytes: 2_000_000,
            capture_bytes: 3_000_000,
            ..StorageUsage::default()
        }));
        let rows = page.view(true).rows;
        let size = |label: &str| {
            rows.iter()
                .find(|r| r.label == label)
                .map(|r| r.size.clone())
        };
        assert_eq!(size("Logs"), Some(format_bytes(2_000_000)));
        assert_eq!(size("Recordings"), Some(format_bytes(3_000_000)));
    }

    #[test]
    fn offline_nothing_is_asked() {
        let mut page = Storage::new();
        assert!(page.update(Event::Opened).is_empty());
        assert!(!page.view(true).can_reclaim);
    }
}
