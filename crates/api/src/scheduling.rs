//! Wire types of the `scheduling.*` methods (plan 9be2c046).

use ot_domain::{Chat, ChatTurn, Schedule, ScheduleRun, ScheduleRunStatus, UnixMillis};
use serde::{Deserialize, Serialize};

/// How many runs `scheduling.runs` returns when the caller names no limit.
pub const SCHEDULE_RUNS_DEFAULT: u32 = 50;
/// The most runs one `scheduling.runs` call returns.
pub const SCHEDULE_RUNS_MAX: u32 = 200;

/// How many recent run statuses a [`ScheduleListItem`] carries.
pub const SCHEDULE_RECENT_RUNS: u32 = 7;

/// The page size `scheduling.runs` uses for a requested `limit`.
#[must_use]
pub fn schedule_runs_limit(limit: Option<u32>) -> u32 {
    limit.map_or(SCHEDULE_RUNS_DEFAULT, |limit| {
        limit.clamp(1, SCHEDULE_RUNS_MAX)
    })
}

/// A schedule as a list or editor shows it: the schedule, its timing in words and its newest run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleListItem {
    pub schedule: Schedule,
    /// The schedule in words, in its time zone ("Weekdays at 09:00 (Europe/Berlin)").
    pub description: String,
    /// The newest run, if it has ever fired or been skipped.
    pub last_run: Option<ScheduleRun>,
    /// The statuses of the newest runs, at most [`SCHEDULE_RECENT_RUNS`], oldest first so the
    /// newest is last: the list row's history strip.
    #[serde(default)]
    pub recent_runs: Vec<ScheduleRunStatus>,
}

/// What `scheduling.preview` returns before a schedule is saved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchedulePreview {
    /// The next fires from now, at most five, soonest first (fewer for a `once` spec).
    pub next_fires: Vec<UnixMillis>,
    pub description: String,
}

/// What one allowed command grants on an agent (`scheduling.allowedCommandForms`, plan
/// 01a2804e): the entry itself, a wider form the agent's own allow-list can only say, or a refusal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllowedCommandGrant {
    /// The entry as asked, in OT's format (`npm run build *`).
    pub command: String,
    /// What the agent actually allows when it cannot say the entry itself (`npm run *`); none
    /// when it allows exactly the entry, or refuses it.
    #[serde(default)]
    pub effective: Option<String>,
    /// Why the agent cannot take the entry at all; a save naming it is refused.
    #[serde(default)]
    pub refused: Option<String>,
}

/// What `scheduling.runNow` wrote: the run and the chat turn it wraps.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRunStarted {
    pub run: ScheduleRun,
    pub chat: Chat,
    pub turn: ChatTurn,
    /// The turn waits behind a running turn of the same chat instead of starting now.
    pub queued: bool,
}

/// One change on the schedules list stream: the schedule as it is now, so a client replaces its
/// row. A deleted schedule arrives with `deletedAt` set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleListChanged {
    /// The change's position in the durable event log.
    pub event_id: i64,
    pub item: ScheduleListItem,
}
