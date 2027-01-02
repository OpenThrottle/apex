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
    /// The sizes that are known at once; the folders are being measured.
    Summary(StorageUsage),
    /// All the sizes.
    Loaded(StorageUsage),
    LoadFailed(ClientFailure),
    Reclaimed(StorageReclaimed),
    ReclaimFailed(ClientFailure),
    /// The Reclaim outlasted its call and is still running.
    ReclaimSlow,
    /// The Reclaim outlasted its call, and nobody can say how it ended.
    ReclaimUnknown,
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
    /// Reading the sizes. Those of the folders take a moment and say so in their own rows.
    pub loading: bool,
    /// "Refresh", or "Measuring…" while the sizes are read.
    pub refresh_label: String,
    /// Refresh and Try again can be pressed: one measurement runs at a time.
    pub can_refresh: bool,
    /// Why they cannot, when it is not that one is running.
    pub refresh_disabled_reason: Option<String>,
    /// Why the sizes could not be read. Never about Reclaim, whose own is `notice`.
    pub sizes_notice: Option<String>,
    /// "Reclaim", or "Reclaiming…" while it runs.
    pub reclaim_label: String,
    pub reclaiming: bool,
    /// How a Reclaim that takes long is doing, or that nobody can say how it ended.
    pub reclaim_note: Option<String>,
    /// Why Reclaim cannot be pressed or just failed. Never about the sizes.
    pub notice: Option<String>,
    pub can_reclaim: bool,
    /// "Last Reclaim freed 12.4 MB".
    pub last_result: Option<String>,
    /// How long logs and recordings are kept; empty until the sizes are read, and on an older otd.
    pub retention: Vec<RetentionRowView>,
    /// The dialog before something is kept for less long.
    pub confirm: Option<RetentionConfirmView>,
}

const RECLAIM_RUNNING: &str = "Compacting the database. This can take a minute on a large one.";
const RECLAIM_SLOW: &str = "Still compacting the database. It takes longer than a minute on a large one, and goes on if you leave this page.";
const RECLAIM_UNKNOWN: &str = "Reclaim took longer than a minute, and OpenThrottle cannot say whether it has finished. Open this page again in a while to see the database's size.";

/// A size, as a lower bound when counting it was cut short.
fn size(bytes: u64, capped: bool) -> String {
    if capped {
        format!("at least {}", format_bytes(bytes))
    } else {
        format_bytes(bytes)
    }
}

#[derive(Debug, Default)]
pub struct Storage {
    usage: Option<StorageUsage>,
    /// `usage` has the folders' sizes, if only those of an earlier measurement.
    measured: bool,
    /// Measurements that have not answered yet. Opening the page again, or a Reclaim that ends,
    /// starts one beside another.
    measuring: u32,
    load_error: Option<String>,
    reclaiming: bool,
    reclaim_note: Option<&'static str>,
    reclaim_error: Option<String>,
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

    /// Start a measurement. An error of the one before is over with it.
    fn measure(&mut self) -> Effect {
        self.measuring += 1;
        self.load_error = None;
        Effect::LoadStorage
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Retention(event) => {
                let current = self.usage.and_then(|usage| usage.retention);
                self.retention.update(event, current, self.online)
            }
            Event::Opened => {
                if !self.online {
                    return Vec::new();
                }
                vec![self.measure()]
            }
            Event::Refresh => {
                if !self.online || self.measuring > 0 {
                    return Vec::new();
                }
                vec![self.measure()]
            }
            Event::Reclaim => {
                if !self.online || self.reclaiming {
                    return Vec::new();
                }
                self.reclaiming = true;
                self.reclaim_note = Some(RECLAIM_RUNNING);
                self.reclaim_error = None;
                vec![Effect::ReclaimStorage]
            }
            Event::Summary(summary) => {
                // The folders keep the sizes last measured until the new ones are in.
                let before = self.usage.unwrap_or_default();
                self.usage = Some(StorageUsage {
                    worktree_bytes: before.worktree_bytes,
                    worktrees_capped: before.worktrees_capped,
                    worktree_cache_bytes: before.worktree_cache_bytes,
                    worktree_cache_capped: before.worktree_cache_capped,
                    log_bytes: before.log_bytes,
                    capture_bytes: before.capture_bytes,
                    captures_capped: before.captures_capped,
                    ..summary
                });
                Vec::new()
            }
            Event::Loaded(usage) => {
                self.measuring = self.measuring.saturating_sub(1);
                self.load_error = None;
                self.measured = true;
                self.usage = Some(usage);
                Vec::new()
            }
            Event::LoadFailed(failure) => {
                self.measuring = self.measuring.saturating_sub(1);
                // One still running has the last word. An unreachable daemon counts too: once it
                // is back, nothing else on the page says why the sizes are missing.
                if self.measuring == 0 {
                    self.load_error = Some(failure.message);
                }
                Vec::new()
            }
            Event::ReclaimSlow => {
                self.reclaim_note = Some(RECLAIM_SLOW);
                Vec::new()
            }
            Event::ReclaimUnknown => {
                self.reclaiming = false;
                self.reclaim_note = Some(RECLAIM_UNKNOWN);
                Vec::new()
            }
            Event::Reclaimed(done) => {
                self.reclaiming = false;
                self.reclaim_note = None;
                self.reclaim_error = None;
                self.last = Some(done);
                vec![
                    Effect::Toast(Toast::success(format!(
                        "Freed {}",
                        format_bytes(done.freed())
                    ))),
                    self.measure(),
                ]
            }
            Event::ReclaimFailed(failure) => {
                self.reclaiming = false;
                self.reclaim_note = None;
                self.reclaim_error = failure.display();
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
        let loading = self.measuring > 0;
        let folder = |bytes, capped| {
            if self.measured {
                size(bytes, capped)
            } else if loading {
                "Measuring…".to_owned()
            } else {
                "Not measured".to_owned()
            }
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
                    detail: "The daemon's own log and trace files.".to_owned(),
                    size: folder(usage.log_bytes, false),
                },
                StorageRowView {
                    label: "Recordings".to_owned(),
                    detail: "Screen recordings made in the Browser pane.".to_owned(),
                    size: folder(usage.capture_bytes, usage.captures_capped),
                },
                StorageRowView {
                    label: "Automation-run worktrees".to_owned(),
                    detail: "Remove them in Settings › Automations.".to_owned(),
                    size: folder(usage.worktree_bytes, usage.worktrees_capped),
                },
                StorageRowView {
                    label: "Fast worktree clone cache".to_owned(),
                    detail:
                        "Checkouts new worktrees are cloned from. Removed after 30 days unused."
                            .to_owned(),
                    size: folder(usage.worktree_cache_bytes, usage.worktree_cache_capped),
                },
            ]
        } else {
            Vec::new()
        };
        let notice = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else {
            self.reclaim_error.clone()
        };
        StorageView {
            retention: self.retention.rows(
                self.usage.and_then(|usage| usage.retention),
                self.online,
                local,
            ),
            confirm: self.retention.confirm(),
            rows,
            loading,
            refresh_label: if loading { "Measuring…" } else { "Refresh" }.to_owned(),
            can_refresh: self.online && !loading,
            refresh_disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            sizes_notice: self.load_error.clone().filter(|_| self.online),
            reclaim_label: if self.reclaiming {
                "Reclaiming…".to_owned()
            } else {
                "Reclaim".to_owned()
            },
            reclaiming: self.reclaiming,
            reclaim_note: self.reclaim_note.map(str::to_owned),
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

    fn size_of(page: &Storage, label: &str) -> String {
        let rows = page.view(true).rows;
        let row = rows.into_iter().find(|row| row.label == label);
        row.expect("a row").size
    }

    #[test]
    fn the_folders_are_measured_after_the_rest_is_shown() {
        let mut page = Storage::new();
        page.set_online(true);
        page.update(Event::Opened);
        let summary = StorageUsage {
            database_bytes: 5_000_000,
            ..StorageUsage::default()
        };
        page.update(Event::Summary(summary));
        assert_eq!(size_of(&page, "Database"), format_bytes(5_000_000));
        for folder in [
            "Logs",
            "Recordings",
            "Automation-run worktrees",
            "Fast worktree clone cache",
        ] {
            assert_eq!(size_of(&page, folder), "Measuring…");
        }

        // What was cut short says so, and stays on screen while it is measured again.
        page.update(Event::Loaded(StorageUsage {
            worktree_bytes: 7_000_000,
            worktrees_capped: true,
            worktree_cache_bytes: 6_000_000,
            worktree_cache_capped: true,
            capture_bytes: 3_000_000,
            captures_capped: true,
            ..summary
        }));
        page.update(Event::Opened);
        page.update(Event::Summary(summary));
        for (folder, bytes) in [
            ("Recordings", 3_000_000),
            ("Automation-run worktrees", 7_000_000),
            ("Fast worktree clone cache", 6_000_000),
        ] {
            let least = format!("at least {}", format_bytes(bytes));
            assert_eq!(size_of(&page, folder), least);
        }
    }

    #[test]
    fn sizes_that_could_not_be_read_are_not_a_failed_reclaim() {
        let mut page = Storage::new();
        page.set_online(true);
        page.update(Event::Opened);
        page.update(Event::Summary(StorageUsage::default()));
        let failure = ClientFailure::new(crate::client::FailureKind::TimedOut, "too long");
        page.update(Event::LoadFailed(failure));
        let view = page.view(true);
        assert_eq!(view.sizes_notice.as_deref(), Some("too long"));
        assert_eq!(view.notice, None);
        assert_eq!(size_of(&page, "Logs"), "Not measured");
        page.update(Event::Opened);
        assert_eq!(page.view(true).sizes_notice, None);
    }

    fn timed_out() -> ClientFailure {
        ClientFailure::new(crate::client::FailureKind::TimedOut, "too long")
    }

    #[test]
    fn refresh_measures_again_one_at_a_time_and_keeps_the_sizes() {
        let mut page = Storage::new();
        page.set_online(true);
        page.update(Event::Opened);
        let view = page.view(true);
        assert_eq!(view.refresh_label, "Measuring…");
        assert!(!view.can_refresh);
        assert!(page.update(Event::Refresh).is_empty());

        let sizes = StorageUsage {
            log_bytes: 2_000_000,
            ..StorageUsage::default()
        };
        page.update(Event::Loaded(sizes));
        let view = page.view(true);
        assert_eq!(view.refresh_label, "Refresh");
        assert!(view.can_refresh);

        assert_eq!(page.update(Event::Refresh), [Effect::LoadStorage]);
        assert!(!page.view(true).can_refresh);
        assert_eq!(size_of(&page, "Logs"), format_bytes(2_000_000));
        page.update(Event::LoadFailed(timed_out()));
        assert_eq!(size_of(&page, "Logs"), format_bytes(2_000_000));
        assert_eq!(page.view(true).sizes_notice.as_deref(), Some("too long"));
    }

    #[test]
    fn a_failed_measurement_can_be_tried_again() {
        let mut page = Storage::new();
        page.set_online(true);
        page.update(Event::Opened);
        // The daemon went away: said once it is back, with a way to measure again.
        page.update(Event::LoadFailed(ClientFailure::unreachable("gone")));
        let view = page.view(true);
        assert_eq!(view.sizes_notice.as_deref(), Some("gone"));
        assert!(view.rows.is_empty() && view.can_refresh);

        assert_eq!(page.update(Event::Refresh), [Effect::LoadStorage]);
        let view = page.view(true);
        assert!(view.loading && view.sizes_notice.is_none());
        page.update(Event::Loaded(StorageUsage::default()));
        let view = page.view(true);
        assert!(!view.loading && view.sizes_notice.is_none() && !view.rows.is_empty());
    }

    #[test]
    fn each_error_goes_when_its_own_action_starts_again() {
        let mut page = Storage::new();
        page.set_online(true);
        page.update(Event::Opened);
        page.update(Event::LoadFailed(timed_out()));
        page.update(Event::Reclaim);
        let refused = ClientFailure::new(crate::client::FailureKind::Other, "a run is active");
        page.update(Event::ReclaimFailed(refused));
        let notices = |page: &Storage| {
            let view = page.view(true);
            (view.sizes_notice, view.notice)
        };
        let (sizes, reclaim) = (
            Some("too long".to_owned()),
            Some("a run is active".to_owned()),
        );
        assert_eq!(notices(&page), (sizes.clone(), reclaim.clone()));

        page.update(Event::Refresh);
        assert_eq!(notices(&page), (None, reclaim));
        page.update(Event::LoadFailed(timed_out()));
        page.update(Event::Reclaim);
        assert_eq!(notices(&page), (sizes, None));

        // The sizes are measured again after a Reclaim, which is a start as well.
        page.update(Event::Reclaimed(StorageReclaimed::default()));
        assert_eq!(notices(&page), (None, None));
        assert!(page.view(true).loading);
    }

    #[test]
    fn of_two_measurements_the_last_to_answer_says_how_it_went() {
        let mut page = Storage::new();
        page.set_online(true);
        page.update(Event::Opened);
        assert_eq!(page.update(Event::Opened), [Effect::LoadStorage]);
        page.update(Event::LoadFailed(timed_out()));
        let view = page.view(true);
        assert!(view.loading && !view.can_refresh && view.sizes_notice.is_none());
        page.update(Event::Loaded(StorageUsage::default()));
        assert!(page.view(true).can_refresh);
    }

    #[test]
    fn a_reclaim_that_takes_long_is_not_a_failure() {
        let mut page = Storage::new();
        page.set_online(true);
        page.update(Event::Reclaim);
        assert!(page.update(Event::ReclaimSlow).is_empty());
        let view = page.view(true);
        assert!(view.reclaiming && !view.can_reclaim && view.notice.is_none());
        assert_eq!(view.reclaim_note.as_deref(), Some(RECLAIM_SLOW));
        assert!(page.update(Event::ReclaimUnknown).is_empty());
        let view = page.view(true);
        assert!(!view.reclaiming && view.notice.is_none());
        assert_eq!(view.reclaim_note.as_deref(), Some(RECLAIM_UNKNOWN));
    }

    #[test]
    fn offline_nothing_is_asked() {
        let mut page = Storage::new();
        assert!(page.update(Event::Opened).is_empty());
        assert!(page.update(Event::Refresh).is_empty());
        let view = page.view(true);
        assert!(!view.can_reclaim && !view.can_refresh);
        assert_eq!(
            view.refresh_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
    }
}
