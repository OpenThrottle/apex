//! Settings › Storage's Keep rows (OT plan 01a2bf4f, decision 16): how many days `otd` keeps its log
//! files (`logs.retentionDays`) and the recordings it saved (`captures.retentionDays`, forever unless
//! set).
//!
//! Keeping longer is saved at once. Keeping less first asks otd what it would delete
//! (`storage.retentionPreview`) and shows that amount in a dialog; nothing is written before the
//! user confirms it.

use ot_client::domain::{MAX_CAPTURE_RETENTION_DAYS, MAX_LOG_RETENTION_DAYS, SettingKey};
use ot_client::{RetentionPreview, StorageRetention};

use crate::automation_worktrees::format_bytes;
use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;
use crate::toasts::Toast;

/// The days the captures row starts at when it is switched on.
const FIRST_CAPTURE_DAYS: u32 = 30;
/// Why a paired app cannot change a row: the daemon refuses it too.
const REMOTE_REASON: &str = "Change this on the computer itself";

/// What a row keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetentionKind {
    Logs,
    Captures,
}

impl RetentionKind {
    #[must_use]
    pub const fn key(self) -> SettingKey {
        match self {
            Self::Logs => SettingKey::LogsRetentionDays,
            Self::Captures => SettingKey::CapturesRetentionDays,
        }
    }

    const fn max_days(self) -> u32 {
        match self {
            Self::Logs => MAX_LOG_RETENTION_DAYS,
            Self::Captures => MAX_CAPTURE_RETENTION_DAYS,
        }
    }

    const fn noun(self, one: bool) -> &'static str {
        match (self, one) {
            (Self::Logs, true) => "log file",
            (Self::Logs, false) => "log files",
            (Self::Captures, true) => "recording",
            (Self::Captures, false) => "recordings",
        }
    }
}

/// A row: a day count, with a switch where it can be off (kept forever).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetentionRowView {
    pub kind: RetentionKind,
    pub label: String,
    pub detail: String,
    /// A limit is set: the day count shows.
    pub on: bool,
    /// It can be switched off, which keeps everything.
    pub can_be_off: bool,
    pub days: u32,
    pub max_days: u32,
    pub unit_label: String,
    /// Shown in place of the count while off.
    pub off_label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

/// The dialog before something is kept for less long.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetentionConfirmView {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A row's day count or switch; `None` keeps everything.
    Set {
        kind: RetentionKind,
        days: Option<u32>,
    },
    Previewed {
        kind: RetentionKind,
        days: Option<u32>,
        preview: RetentionPreview,
    },
    Confirm,
    Cancel,
    Saved,
    /// The preview or the write was refused.
    Failed(ClientFailure),
}

/// A value chosen that keeps less than the one saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Asked {
    kind: RetentionKind,
    days: Option<u32>,
    /// What it deletes; `None` until otd has said.
    preview: Option<RetentionPreview>,
}

#[derive(Debug, Default)]
pub(super) struct Retention {
    asked: Option<Asked>,
    saving: bool,
}

fn day_count(days: u32) -> String {
    if days == 1 {
        "1 day".to_owned()
    } else {
        format!("{days} days")
    }
}

/// `days` keeps less than `current`; `None` is forever.
fn keeps_less(days: Option<u32>, current: Option<u32>) -> bool {
    days.unwrap_or(u32::MAX) < current.unwrap_or(u32::MAX)
}

impl Retention {
    pub(super) fn update(
        &mut self,
        event: Event,
        current: Option<StorageRetention>,
        online: bool,
    ) -> Vec<Effect> {
        match event {
            Event::Set { kind, days } => {
                let Some(current) = current.filter(|_| online && !self.saving) else {
                    return Vec::new();
                };
                let current = match kind {
                    RetentionKind::Logs => Some(current.log_days),
                    RetentionKind::Captures => current.capture_days,
                };
                let days = match (kind, days) {
                    (RetentionKind::Logs, None) => return Vec::new(),
                    (_, days) => days.map(|days| days.clamp(1, kind.max_days())),
                };
                if days == current {
                    return Vec::new();
                }
                if keeps_less(days, current) {
                    self.asked = Some(Asked {
                        kind,
                        days,
                        preview: None,
                    });
                    return vec![Effect::PreviewRetention { kind, days }];
                }
                self.save(kind, days)
            }
            Event::Previewed {
                kind,
                days,
                preview,
            } => {
                // An answer for a value since changed or cancelled is dropped.
                if let Some(asked) = &mut self.asked
                    && (asked.kind, asked.days) == (kind, days)
                {
                    asked.preview = Some(preview);
                }
                Vec::new()
            }
            Event::Confirm => match self.asked.filter(|asked| asked.preview.is_some()) {
                Some(asked) if online => self.save(asked.kind, asked.days),
                _ => Vec::new(),
            },
            Event::Cancel => {
                self.asked = None;
                Vec::new()
            }
            Event::Saved => {
                self.saving = false;
                vec![Effect::LoadStorage]
            }
            Event::Failed(failure) => {
                self.saving = false;
                self.asked = None;
                vec![Effect::Toast(Toast::error_from(
                    "Could not change how long files are kept",
                    &failure,
                ))]
            }
        }
    }

    fn save(&mut self, kind: RetentionKind, days: Option<u32>) -> Vec<Effect> {
        self.asked = None;
        self.saving = true;
        vec![Effect::SaveRetention { kind, days }]
    }

    pub(super) fn rows(
        &self,
        current: Option<StorageRetention>,
        online: bool,
        local: bool,
    ) -> Vec<RetentionRowView> {
        // An older daemon has no such settings.
        let Some(current) = current else {
            return Vec::new();
        };
        let reason = if !online {
            Some(OFFLINE_REASON.to_owned())
        } else if !local {
            Some(REMOTE_REASON.to_owned())
        } else {
            None
        };
        let row = |kind: RetentionKind, days: Option<u32>, reason: Option<String>| {
            RetentionRowView {
                kind,
                label: match kind {
                    RetentionKind::Logs => "Keep logs for",
                    RetentionKind::Captures => "Delete old recordings",
                }
                .to_owned(),
                detail: match kind {
                    RetentionKind::Logs => match current.log_files {
                        Some(files) => format!(
                            "otd was started with --log-files, which keeps the newest {files} whatever is set here."
                        ),
                        None => {
                            "Log and trace files, a new one of each a day. Today's are always kept."
                                .to_owned()
                        }
                    },
                    RetentionKind::Captures => "Browser pane recordings older than this are \
                         deleted. Attachments and loop run screenshots are never touched."
                        .to_owned(),
                },
                on: days.is_some(),
                can_be_off: kind == RetentionKind::Captures,
                days: days.unwrap_or(FIRST_CAPTURE_DAYS),
                max_days: kind.max_days(),
                unit_label: if days == Some(1) { "day" } else { "days" }.to_owned(),
                off_label: "Kept forever".to_owned(),
                enabled: reason.is_none() && !self.saving,
                disabled_reason: reason,
            }
        };
        let fixed = current
            .log_files
            .map(|_| "Set by otd's --log-files".to_owned());
        vec![
            row(
                RetentionKind::Logs,
                Some(current.log_days),
                reason.clone().or(fixed),
            ),
            row(RetentionKind::Captures, current.capture_days, reason),
        ]
    }

    pub(super) fn confirm(&self) -> Option<RetentionConfirmView> {
        let asked = self.asked?;
        let (preview, days) = (asked.preview?, asked.days?);
        let kept = day_count(days);
        let noun = asked.kind.noun(preview.files == 1);
        let (message, confirm_label) = if preview.files == 0 {
            (
                format!(
                    "No {} are older than that, so nothing is deleted now. Later ones are deleted once they are.",
                    asked.kind.noun(false)
                ),
                format!("Keep for {kept}"),
            )
        } else {
            (
                format!(
                    "This deletes {} {noun} ({}) now. You cannot undo it.",
                    preview.files,
                    format_bytes(preview.bytes)
                ),
                format!("Delete {} {noun}", preview.files),
            )
        };
        Some(RetentionConfirmView {
            title: format!("Keep {} for {kept}?", asked.kind.noun(false)),
            message,
            confirm_label,
            cancel_label: "Cancel".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: StorageRetention = StorageRetention {
        log_days: 7,
        log_files: None,
        capture_days: None,
    };

    fn set(page: &mut Retention, kind: RetentionKind, days: Option<u32>) -> Vec<Effect> {
        page.update(Event::Set { kind, days }, Some(NOW), true)
    }

    #[test]
    fn keeping_less_asks_with_the_amount_and_writes_only_once_confirmed() {
        let mut page = Retention::default();
        let (kind, days) = (RetentionKind::Captures, Some(30));
        assert_eq!(
            set(&mut page, kind, days),
            [Effect::PreviewRetention { kind, days }]
        );
        assert_eq!(page.confirm(), None, "not before the amount is known");
        assert!(page.update(Event::Confirm, Some(NOW), true).is_empty());
        let preview = RetentionPreview {
            files: 3,
            bytes: 12 * 1024 * 1024,
        };
        page.update(
            Event::Previewed {
                kind,
                days,
                preview,
            },
            Some(NOW),
            true,
        );
        let confirm = page.confirm().expect("asks");
        assert_eq!(confirm.title, "Keep recordings for 30 days?");
        assert_eq!(
            confirm.message,
            "This deletes 3 recordings (12.0 MB) now. You cannot undo it."
        );
        assert_eq!(confirm.confirm_label, "Delete 3 recordings");
        assert_eq!(
            page.update(Event::Confirm, Some(NOW), true),
            [Effect::SaveRetention { kind, days }]
        );
        assert_eq!(page.confirm(), None);
        assert_eq!(
            page.update(Event::Saved, Some(NOW), true),
            [Effect::LoadStorage]
        );
    }

    #[test]
    fn keeping_longer_is_saved_at_once_and_cancel_writes_nothing() {
        let mut page = Retention::default();
        let kind = RetentionKind::Logs;
        assert_eq!(
            set(&mut page, kind, Some(9_999)),
            [Effect::SaveRetention {
                kind,
                days: Some(365)
            }]
        );
        page.update(Event::Saved, Some(NOW), true);
        assert!(set(&mut page, kind, Some(7)).is_empty(), "unchanged");
        assert!(
            set(&mut page, kind, None).is_empty(),
            "logs are never kept forever"
        );
        assert_eq!(set(&mut page, kind, Some(0)).len(), 1);
        page.update(Event::Cancel, Some(NOW), true);
        let late = Event::Previewed {
            kind,
            days: Some(1),
            preview: RetentionPreview::default(),
        };
        page.update(late, Some(NOW), true);
        assert_eq!(page.confirm(), None, "a late answer does not ask again");
        assert!(page.update(Event::Confirm, Some(NOW), true).is_empty());
    }

    #[test]
    fn a_paired_app_and_a_fixed_file_count_cannot_change_a_row() {
        let page = Retention::default();
        let rows = page.rows(Some(NOW), true, true);
        assert!(rows.iter().all(|row| row.enabled));
        assert_eq!((rows[0].days, rows[0].on), (7, true));
        assert!(!rows[1].on, "recordings are kept forever by default");
        assert!(page.rows(Some(NOW), true, false).iter().all(|r| !r.enabled));
        let fixed = StorageRetention {
            log_files: Some(3),
            ..NOW
        };
        let rows = page.rows(Some(fixed), true, true);
        assert!(!rows[0].enabled && rows[1].enabled);
        assert!(page.rows(None, true, true).is_empty(), "an older daemon");
    }
}
