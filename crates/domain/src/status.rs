//! The lifecycle status plans and tasks share, matching v1's `work_status` enum.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Where a plan or task is in its lifecycle. Stored and sent as the upper-case name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WorkStatus {
    Backlog,
    Blocked,
    Canceled,
    Completed,
    InProgress,
    Pending,
    Promoted,
    Queued,
    Skipped,
}

impl WorkStatus {
    /// Every status, in declaration order.
    pub const ALL: [Self; 9] = [
        Self::Backlog,
        Self::Blocked,
        Self::Canceled,
        Self::Completed,
        Self::InProgress,
        Self::Pending,
        Self::Promoted,
        Self::Queued,
        Self::Skipped,
    ];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Backlog => "BACKLOG",
            Self::Blocked => "BLOCKED",
            Self::Canceled => "CANCELED",
            Self::Completed => "COMPLETED",
            Self::InProgress => "IN_PROGRESS",
            Self::Pending => "PENDING",
            Self::Promoted => "PROMOTED",
            Self::Queued => "QUEUED",
            Self::Skipped => "SKIPPED",
        }
    }

    /// Whether a plan cannot be marked `COMPLETED` while a task has this status: the work is
    /// still open (v1's rule). `BACKLOG` is deliberately not one: it is parked, not pending.
    #[must_use]
    pub const fn blocks_plan_completion(self) -> bool {
        matches!(
            self,
            Self::Blocked | Self::InProgress | Self::Pending | Self::Queued
        )
    }

    /// Whether no more work will happen on it.
    #[must_use]
    pub const fn is_resolved(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Canceled | Self::Skipped | Self::Promoted
        )
    }
}

/// A status string that is not one of [`WorkStatus`].
#[derive(Debug, thiserror::Error)]
#[error("unknown status: {0:?}")]
pub struct StatusParseError(String);

impl StatusParseError {
    pub(crate) const fn new(value: String) -> Self {
        Self(value)
    }
}

impl FromStr for WorkStatus {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|status| status.as_str() == s)
            .ok_or_else(|| StatusParseError(s.to_owned()))
    }
}

impl fmt::Display for WorkStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_round_trips() -> Result<(), StatusParseError> {
        for status in WorkStatus::ALL {
            assert_eq!(status.as_str().parse::<WorkStatus>()?, status);
        }
        Ok(())
    }

    #[test]
    fn only_open_work_blocks_a_plan_from_completing() {
        let blocking: Vec<_> = WorkStatus::ALL
            .into_iter()
            .filter(|s| s.blocks_plan_completion())
            .collect();
        assert_eq!(
            blocking,
            [
                WorkStatus::Blocked,
                WorkStatus::InProgress,
                WorkStatus::Pending,
                WorkStatus::Queued
            ]
        );
    }

    #[test]
    fn serde_matches_the_stored_form() -> Result<(), serde_json::Error> {
        // The wire form and the stored form must agree, or v1 imports break.
        for status in WorkStatus::ALL {
            assert_eq!(serde_json::to_string(&status)?, format!("\"{status}\""));
        }
        Ok(())
    }
}
