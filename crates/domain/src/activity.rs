//! Activity: what happened across plans in a window of time, and the last thing that happened on
//! a plan or task. The read side behind `get_activity_by_date` and `get_last_activity`.

use serde::{Deserialize, Serialize};

use crate::{
    ArtifactId, PlanId, RepositoryId, RunId, RunStatus, SessionId, TaskId, UnixMillis, WorkStatus,
};

/// Rows in one page of activity when the caller names no limit, and the most a page holds.
pub const ACTIVITY_PAGE_MAX: i64 = 500;

const MILLIS_PER_DAY: i64 = 86_400_000;

/// A commit the work ledger recorded in the window. It is attributed to its most specific subject:
/// a task when one of the artifact's subjects is a task, otherwise the plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityCommit {
    pub id: ArtifactId,
    /// When the ledger recorded the commit (apex does not store the commit's own time).
    pub created_at: UnixMillis,
    pub plan_id: PlanId,
    pub plan_title: String,
    pub task_id: Option<TaskId>,
    pub task_title: Option<String>,
    pub repository_id: RepositoryId,
    /// `owner/repo` from the repository's remote, else its name.
    pub repo: String,
    pub sha: String,
    /// Always `None`: apex does not keep commit messages. Present so v1's shape holds.
    pub message: Option<String>,
}

/// A chunk of plan output appended in the window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityOutput {
    pub id: i64,
    pub created_at: UnixMillis,
    pub plan_id: PlanId,
    pub plan_title: String,
    pub task_id: Option<TaskId>,
    pub iteration: Option<i64>,
    pub content: String,
}

/// A task created or changed in the window (its `updated_at` falls in it). Completing a task is
/// a change, so it shows here with `status` `COMPLETED`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityTask {
    pub id: TaskId,
    pub plan_id: PlanId,
    pub plan_title: String,
    pub title: String,
    pub status: WorkStatus,
    pub updated_at: UnixMillis,
}

/// A plan created or changed in the window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityPlan {
    pub id: PlanId,
    pub title: String,
    pub status: WorkStatus,
    pub updated_at: UnixMillis,
}

/// A work session that started or ended in the window (apex only; v1's activity has no sessions).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivitySession {
    pub id: SessionId,
    pub plan_id: PlanId,
    pub plan_title: String,
    pub task_id: TaskId,
    pub task_title: String,
    pub model: Option<String>,
    pub started_at: UnixMillis,
    pub ended_at: Option<UnixMillis>,
}

impl ActivitySession {
    /// The time the session counts at: when it ended, or started while it is open.
    #[must_use]
    pub fn at(&self) -> UnixMillis {
        self.ended_at.unwrap_or(self.started_at)
    }
}

/// A plan run that started or settled in the window (apex only).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityRun {
    pub id: RunId,
    pub plan_id: PlanId,
    pub plan_title: String,
    pub driver: String,
    pub model: Option<String>,
    pub branch: Option<String>,
    pub status: RunStatus,
    pub created_at: UnixMillis,
    pub settled_at: Option<UnixMillis>,
}

impl ActivityRun {
    /// The time the run counts at: when it settled, or was created while it is open.
    #[must_use]
    pub fn at(&self) -> UnixMillis {
        self.settled_at.unwrap_or(self.created_at)
    }
}

/// One page of activity in a window. Every row of every kind is ordered newest first together,
/// then paged, so `limit` / `offset` count rows across the lists.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub commits: Vec<ActivityCommit>,
    pub output_chunks: Vec<ActivityOutput>,
    pub tasks_updated: Vec<ActivityTask>,
    pub plans_updated: Vec<ActivityPlan>,
    pub sessions: Vec<ActivitySession>,
    pub runs: Vec<ActivityRun>,
    /// Whether rows remain after this page.
    pub has_next: bool,
    /// Rows in the whole window, before paging.
    pub total_count: i64,
}

/// What kind of thing `LastActivity` found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LastActivityKind {
    Commit,
    OutputChunk,
    TaskUpdate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastCommit {
    pub message: Option<String>,
    pub repo: String,
    pub sha: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastOutputChunk {
    pub content: String,
    pub iteration: Option<i64>,
    pub task_id: Option<TaskId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastTaskUpdate {
    pub status: WorkStatus,
    pub task_id: TaskId,
    pub task_title: String,
}

/// The single most recent activity on a plan, or on one of its tasks. Exactly one of `commit`,
/// `output_chunk` and `task_update` is set, matching `kind`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastActivity {
    pub at: UnixMillis,
    pub kind: LastActivityKind,
    pub plan_id: PlanId,
    /// The task asked about, if any (not the task the activity belongs to).
    pub task_id: Option<TaskId>,
    pub summary: String,
    pub commit: Option<LastCommit>,
    pub output_chunk: Option<LastOutputChunk>,
    pub task_update: Option<LastTaskUpdate>,
}

/// The half-open window `[start, end)` an activity query covers, from either one UTC calendar day
/// (`date`, `YYYY-MM-DD`) or the last `days_back` days up to and including `now` (clamped to 1 to
/// 365). Exactly one of the two must be given. Days are UTC, as in v1. Including `now` matters:
/// a write in the same millisecond as the query is what was just done, not the future.
pub fn activity_window(
    date: Option<&str>,
    days_back: Option<i64>,
    now: UnixMillis,
) -> Result<(UnixMillis, UnixMillis), String> {
    let date = date.map(str::trim).filter(|date| !date.is_empty());
    match (date, days_back) {
        (Some(date), None) => {
            let start = parse_date(date)?;
            Ok((start, start.plus_millis(MILLIS_PER_DAY)))
        }
        (None, Some(days)) => {
            let end = now.plus_millis(1);
            Ok((end.plus_millis(-days.clamp(1, 365) * MILLIS_PER_DAY), end))
        }
        _ => Err("provide exactly one of date (YYYY-MM-DD) or daysBack (1-365)".to_owned()),
    }
}

/// Midnight UTC at the start of `YYYY-MM-DD`.
fn parse_date(text: &str) -> Result<UnixMillis, String> {
    let bad = || format!("date must be YYYY-MM-DD, got {text:?}");
    let mut parts = text.split('-');
    let (Some(year), Some(month), Some(day), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad());
    };
    let digits =
        |part: &str, len: usize| part.len() == len && part.bytes().all(|b| b.is_ascii_digit());
    if !(digits(year, 4) && digits(month, 2) && digits(day, 2)) {
        return Err(bad());
    }
    let (year, month, day): (i64, i64, i64) = (
        year.parse().map_err(|_| bad())?,
        month.parse().map_err(|_| bad())?,
        day.parse().map_err(|_| bad())?,
    );
    let days = days_from_civil(year, month, day);
    // Rejects 2025-02-30 and the like: the date must survive the round trip.
    if civil_from_days(days) != (year, month, day) {
        return Err(bad());
    }
    Ok(UnixMillis(days * MILLIS_PER_DAY))
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Hinnant's algorithm).
const fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The inverse of [`days_from_civil`]: `(year, month, day)`.
const fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

impl UnixMillis {
    /// `YYYY-MM-DDTHH:MM:SS.mmmZ`, as a JavaScript `Date` prints it.
    #[must_use]
    pub fn to_iso(self) -> String {
        let days = self.0.div_euclid(MILLIS_PER_DAY);
        let millis = self.0.rem_euclid(MILLIS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
            millis / 3_600_000,
            millis / 60_000 % 60,
            millis / 1000 % 60,
            millis % 1000
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_is_one_utc_day() -> Result<(), String> {
        let now = UnixMillis(0);
        let (start, end) = activity_window(Some("2026-11-30"), None, now)?;
        assert_eq!(start.to_iso(), "2026-11-30T00:00:00.000Z");
        assert_eq!(end.to_iso(), "2026-12-01T00:00:00.000Z");
        let (leap, _) = activity_window(Some("2024-02-29"), None, now)?;
        assert_eq!(leap.to_iso(), "2024-02-29T00:00:00.000Z");
        Ok(())
    }

    #[test]
    fn days_back_is_clamped_and_ends_just_after_now() -> Result<(), String> {
        let now = UnixMillis(1_800_000_000_000);
        let after = now.0 + 1;
        let (start, end) = activity_window(None, Some(7), now)?;
        assert_eq!((start.0, end.0), (after - 7 * MILLIS_PER_DAY, after));
        let (start, _) = activity_window(None, Some(9999), now)?;
        assert_eq!(start.0, after - 365 * MILLIS_PER_DAY);
        let (start, _) = activity_window(None, Some(0), now)?;
        assert_eq!(start.0, after - MILLIS_PER_DAY);
        Ok(())
    }

    #[test]
    fn exactly_one_of_date_and_days_back() {
        let now = UnixMillis(0);
        assert!(activity_window(None, None, now).is_err());
        assert!(activity_window(Some("2026-01-01"), Some(3), now).is_err());
        assert!(activity_window(Some(" "), None, now).is_err());
    }

    #[test]
    fn junk_dates_are_refused() {
        for bad in [
            "2026-13-01",
            "2025-02-30",
            "2026-1-1",
            "yesterday",
            "2026-01-01x",
            "2026-01",
        ] {
            assert!(
                activity_window(Some(bad), None, UnixMillis(0)).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn iso_formats_the_epoch_and_a_late_time() {
        assert_eq!(UnixMillis(0).to_iso(), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            UnixMillis(1_700_000_123_456).to_iso(),
            "2023-11-14T22:15:23.456Z"
        );
    }
}
