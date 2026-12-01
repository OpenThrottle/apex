//! Small pieces every screen shares: tones, labels, progress text.

use std::sync::Arc;

use ot_client::domain::{RunStatus, UnixMillis, WorkStatus};
use serde::{Deserialize, Serialize};

/// Why a write intent is disabled while the daemon cannot be reached (ADR-16: the phone is a
/// read-only cache offline).
pub const OFFLINE_REASON: &str = "Offline: reconnect to the daemon to make changes";

/// The colour role a UI gives something. Each maps to a design token (`tone.<name>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tone {
    Neutral,
    Active,
    Success,
    Warning,
    Danger,
}

impl Tone {
    /// The tone of a plan or task status.
    #[must_use]
    pub const fn of_work(status: WorkStatus) -> Self {
        match status {
            WorkStatus::InProgress => Self::Active,
            WorkStatus::Completed => Self::Success,
            WorkStatus::Blocked => Self::Warning,
            WorkStatus::Canceled => Self::Danger,
            _ => Self::Neutral,
        }
    }

    /// The tone of a run status.
    #[must_use]
    pub const fn of_run(status: RunStatus) -> Self {
        match status {
            RunStatus::Queued => Self::Neutral,
            RunStatus::InProgress => Self::Active,
            RunStatus::Completed => Self::Success,
            RunStatus::Failed => Self::Danger,
            RunStatus::Cancelled | RunStatus::Stale => Self::Warning,
        }
    }
}

/// The label a plan or task status is shown with.
#[must_use]
pub const fn work_label(status: WorkStatus) -> &'static str {
    match status {
        WorkStatus::Backlog => "Backlog",
        WorkStatus::Blocked => "Blocked",
        WorkStatus::Canceled => "Canceled",
        WorkStatus::Completed => "Done",
        WorkStatus::InProgress => "Running",
        WorkStatus::Pending => "Pending",
        WorkStatus::Promoted => "Promoted",
        WorkStatus::Queued => "Queued",
        WorkStatus::Skipped => "Skipped",
    }
}

/// The label a run status is shown with.
#[must_use]
pub const fn run_label(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Queued => "Queued",
        RunStatus::InProgress => "Running",
        RunStatus::Completed => "Completed",
        RunStatus::Failed => "Failed",
        RunStatus::Cancelled => "Cancelled",
        RunStatus::Stale => "Lost contact",
    }
}

/// "3 of 7 tasks done" and 0.0 to 1.0 (an empty plan reads as no text, no progress).
pub(crate) fn progress(done: usize, total: usize) -> (String, f32) {
    if total == 0 {
        (String::new(), 0.0)
    } else {
        (
            format!("{done} of {total} tasks done"),
            done as f32 / total as f32,
        )
    }
}

/// Where "now" comes from. Screens that group by age (the chat sidebar) read it, so tests inject
/// a fixed one instead of the system clock.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> i64 + Send + Sync>);

impl Clock {
    /// The system clock.
    #[must_use]
    pub fn system() -> Self {
        Self(Arc::new(|| UnixMillis::now().0))
    }

    /// A clock that always reads `now_ms` (Unix milliseconds).
    #[must_use]
    pub fn fixed(now_ms: i64) -> Self {
        Self(Arc::new(move || now_ms))
    }

    /// A clock that calls `now`.
    #[must_use]
    pub fn from_fn(now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        Self(Arc::new(now))
    }

    /// Unix milliseconds now.
    #[must_use]
    pub fn now_ms(&self) -> i64 {
        (self.0)()
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::system()
    }
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clock")
    }
}

/// `text` cut to at most `max` characters, with an ellipsis note of how much was dropped.
pub(crate) fn clip(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}… ({} more characters)", count - max)
}
