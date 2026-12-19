//! What each time the loop worked a task cost and how it ended (plan 01a28f12): a
//! [`TaskAttempt`] per pass, review round or race, and a [`TaskTurn`] per agent turn in it. The
//! driver's `Finished` totals are the source. A value it did not report is `None`, never 0 or $0.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{
    PlanId, RunId, SessionId, StatusParseError, TaskCheckOutcome, TaskId, TaskReviewId, UnixMillis,
};

/// A string enum with a stored form equal to its snake_case wire form.
macro_rules! stored_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($(#[$vmeta])* $variant,)+
        }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            /// The stored form, the same as the wire form.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }
        }

        impl FromStr for $name {
            type Err = StatusParseError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::ALL
                    .iter()
                    .copied()
                    .find(|value| value.as_str() == s)
                    .ok_or_else(|| StatusParseError::new(s.to_owned()))
            }
        }
    };
}

stored_enum!(
    /// Why the loop worked a task this time.
    TaskAttemptKind {
        /// The task's own pass.
        Task => "task",
        /// A review round sent back on it.
        Review => "review",
        /// A race of several candidates.
        Race => "race",
    }
);

stored_enum!(
    /// How an attempt returned.
    AttemptEnding {
        Committed => "committed",
        NoChanges => "no_changes",
        Blocked => "blocked",
        Paused => "paused",
        Cancelled => "cancelled",
    }
);

stored_enum!(
    /// Which call site in the runner ran a turn.
    TaskTurnKind {
        Task => "task",
        ValidationFix => "validation_fix",
        CommitFix => "commit_fix",
        Review => "review",
        /// A fix for a red final gate, on the last task worked; it belongs to no attempt.
        FinalFix => "final_fix",
        RaceCandidate => "race_candidate",
    }
);

stored_enum!(
    /// How an agent turn ended.
    TurnOutcome {
        Success => "success",
        Error => "error",
        UsageLimited => "usage_limited",
        Cancelled => "cancelled",
        /// The turn outlived the run's `turnTimeoutMinutes` and the runner killed the agent.
        TimedOut => "timed_out",
    }
);

stored_enum!(
    /// What the validation that followed a turn found.
    TurnCheck {
        Passed => "passed",
        Failed => "failed",
        Skipped => "skipped",
    }
);

/// A turn's token counts, as the driver's `Finished` summed them. All four are known together or
/// not at all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnTokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    /// `cache_creation` in the driver's usage; `cache_write` as `usage_entries` names it.
    pub cache_write: u64,
}

/// An attempt as it begins. Its plan, task and start come from its work session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewTaskAttempt {
    pub session_id: SessionId,
    pub run_id: RunId,
    pub kind: TaskAttemptKind,
    /// The review round it answers; only for [`TaskAttemptKind::Review`].
    pub round_id: Option<TaskReviewId>,
    pub driver: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub category: String,
}

/// How an attempt ended, written once when it returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskAttemptFinish {
    pub ending: AttemptEnding,
    /// None when it ended before a check ran.
    pub check_outcome: Option<TaskCheckOutcome>,
    /// A race's winning candidate, 0-based.
    pub winner_candidate: Option<u32>,
    /// The model the CLI reported, when none was known at the start; a known one is kept.
    pub model: Option<String>,
    pub agent_ms: u64,
    pub validation_ms: u64,
}

/// One time the loop worked a task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskAttempt {
    pub session_id: SessionId,
    pub run_id: RunId,
    pub plan_id: PlanId,
    pub task_id: TaskId,
    pub kind: TaskAttemptKind,
    pub round_id: Option<TaskReviewId>,
    pub driver: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub category: String,
    pub check_outcome: Option<TaskCheckOutcome>,
    pub winner_candidate: Option<u32>,
    /// None while the attempt is open.
    pub ending: Option<AttemptEnding>,
    pub started_at: UnixMillis,
    pub ended_at: Option<UnixMillis>,
    pub agent_ms: u64,
    pub validation_ms: u64,
}

/// An agent turn to record.
#[derive(Clone, Debug, PartialEq)]
pub struct NewTaskTurn {
    pub run_id: RunId,
    pub task_id: TaskId,
    /// None exactly for [`TaskTurnKind::FinalFix`].
    pub attempt_id: Option<SessionId>,
    pub kind: TaskTurnKind,
    /// Set exactly for [`TaskTurnKind::RaceCandidate`].
    pub candidate: Option<u32>,
    pub driver: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub agent_session_id: Option<String>,
    pub outcome: TurnOutcome,
    pub turns: Option<u32>,
    pub tokens: Option<TurnTokens>,
    pub cost_usd: Option<f64>,
    pub started_at: UnixMillis,
    pub duration_ms: u64,
    pub check: Option<TurnCheck>,
}

/// A recorded agent turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskTurn {
    pub id: i64,
    pub run_id: RunId,
    pub task_id: TaskId,
    pub attempt_id: Option<SessionId>,
    pub kind: TaskTurnKind,
    pub candidate: Option<u32>,
    pub driver: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub agent_session_id: Option<String>,
    pub outcome: TurnOutcome,
    pub turns: Option<u32>,
    pub tokens: Option<TurnTokens>,
    pub cost_usd: Option<f64>,
    pub started_at: UnixMillis,
    pub duration_ms: u64,
    pub check: Option<TurnCheck>,
}

/// One finished task as the outcome aggregate reads it (plan 01a28f12): a task worked in a run,
/// counted once, by its first pass (the first `task` or `race` attempt). Its totals cover every
/// turn and attempt of the task in that run: fixes, review rounds, race candidates and final-gate
/// fixes. A sum is over the known values, `None` when none is known; the `unknown_*` counts say
/// how many turns did not report it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskOutcomeRow {
    pub run_id: RunId,
    pub plan_id: PlanId,
    pub task_id: TaskId,
    /// The first pass's driver, model and category.
    pub driver: String,
    pub model: Option<String>,
    pub category: String,
    /// The first pass's check; `None` when it ended before one ran.
    pub check_outcome: Option<TaskCheckOutcome>,
    /// When the first pass ended.
    pub ended_at: UnixMillis,
    pub turn_rows: u32,
    pub cost_usd: Option<f64>,
    pub unknown_cost_turns: u32,
    pub turns: Option<u64>,
    pub unknown_turn_count_turns: u32,
    pub tokens: Option<u64>,
    pub unknown_token_turns: u32,
    /// Every ended attempt's span plus every final-gate fix turn's duration.
    pub wall_ms: u64,
}

impl TaskOutcomeRow {
    /// The cost when every turn reported one; a partly known cost is no median input.
    #[must_use]
    pub fn known_cost(&self) -> Option<f64> {
        self.cost_usd.filter(|_| self.unknown_cost_turns == 0)
    }

    /// The agent turns when every turn reported them.
    #[must_use]
    pub fn known_turns(&self) -> Option<u64> {
        self.turns.filter(|_| self.unknown_turn_count_turns == 0)
    }
}

/// How the first passes' gates ended, as task counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateCounts {
    pub passed_first_time: u64,
    pub passed_after_fix: u64,
    pub failed: u64,
    /// Skipped (the final gate checks it) or ended before a check ran.
    pub unchecked: u64,
}

/// [`GateCounts`] as shares of the group's tasks, each 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateShares {
    pub passed_first_time: f64,
    pub passed_after_fix: f64,
    pub failed: f64,
    pub unchecked: f64,
}

/// The finished tasks of one model or category, or of all of them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskOutcomeGroup {
    /// The model or category; `None` for the totals, and for tasks with no known model.
    pub key: Option<String>,
    pub tasks: u64,
    /// Over the known costs; `None` when no turn reported one.
    pub total_cost_usd: Option<f64>,
    /// Over the tasks whose every turn reported a cost; `None` when none did.
    pub median_cost_usd: Option<f64>,
    /// Tasks left out of `median_cost_usd`: some turn of theirs reported no cost.
    pub tasks_without_cost: u64,
    pub median_turns: Option<f64>,
    pub tasks_without_turns: u64,
    pub median_wall_ms: Option<f64>,
    /// Over the known token counts; `None` when no turn reported one.
    pub total_tokens: Option<u64>,
    pub unknown_cost_turns: u64,
    pub unknown_token_turns: u64,
    pub gate: GateCounts,
    pub gate_share: GateShares,
}

/// Finished loop tasks over a window: cost, turns, wall time and first-pass gate outcome, overall,
/// per model and per category.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskOutcomeSummary {
    /// The window, `[start, end)`, over when a task's first pass ended.
    pub start: UnixMillis,
    pub end: UnixMillis,
    pub repository: Option<crate::RepositoryId>,
    pub totals: TaskOutcomeGroup,
    /// Most tasks first, then by name; the unknown model last.
    pub models: Vec<TaskOutcomeGroup>,
    pub categories: Vec<TaskOutcomeGroup>,
}

impl TaskOutcomeSummary {
    /// Aggregate `rows` (one per finished task) over `[start, end)`.
    #[must_use]
    pub fn from_rows(
        start: UnixMillis,
        end: UnixMillis,
        repository: Option<crate::RepositoryId>,
        rows: &[TaskOutcomeRow],
    ) -> Self {
        let all: Vec<&TaskOutcomeRow> = rows.iter().collect();
        Self {
            start,
            end,
            repository,
            totals: TaskOutcomeGroup::of(None, &all),
            models: groups(rows, |row| row.model.clone()),
            categories: groups(rows, |row| Some(row.category.clone())),
        }
    }
}

fn groups(
    rows: &[TaskOutcomeRow],
    key: impl Fn(&TaskOutcomeRow) -> Option<String>,
) -> Vec<TaskOutcomeGroup> {
    let mut by: std::collections::BTreeMap<Option<String>, Vec<&TaskOutcomeRow>> =
        std::collections::BTreeMap::new();
    for row in rows {
        by.entry(key(row)).or_default().push(row);
    }
    let mut out: Vec<TaskOutcomeGroup> = by
        .into_iter()
        .map(|(key, rows)| TaskOutcomeGroup::of(key, &rows))
        .collect();
    out.sort_by(|a, b| {
        b.tasks
            .cmp(&a.tasks)
            .then_with(|| a.key.is_none().cmp(&b.key.is_none()))
            .then_with(|| a.key.cmp(&b.key))
    });
    out
}

/// The median of `values`, the mean of the middle two for an even count; `None` when empty.
fn median(mut values: Vec<f64>) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => values.get(n / 2).copied(),
        _ => Some((values.get(n / 2 - 1)? + values.get(n / 2)?) / 2.0),
    }
}

fn share(count: u64, of: u64) -> f64 {
    if of == 0 {
        0.0
    } else {
        #[expect(clippy::cast_precision_loss, reason = "task counts are far below 2^52")]
        let share = count as f64 / of as f64;
        share
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "turns and milliseconds are far below 2^52"
)]
fn as_f64(value: u64) -> f64 {
    value as f64
}

impl TaskOutcomeGroup {
    fn of(key: Option<String>, rows: &[&TaskOutcomeRow]) -> Self {
        let tasks = rows.len() as u64;
        let costs: Vec<f64> = rows.iter().filter_map(|row| row.known_cost()).collect();
        let turns: Vec<f64> = rows
            .iter()
            .filter_map(|row| row.known_turns().map(as_f64))
            .collect();
        let known_costs = rows.iter().filter_map(|row| row.cost_usd);
        let known_tokens = rows.iter().filter_map(|row| row.tokens);
        let mut gate = GateCounts::default();
        for row in rows {
            match row.check_outcome {
                Some(TaskCheckOutcome::Passed) => gate.passed_first_time += 1,
                Some(TaskCheckOutcome::PassedAfterFix) => gate.passed_after_fix += 1,
                Some(TaskCheckOutcome::Failed) => gate.failed += 1,
                Some(TaskCheckOutcome::Skipped) | None => gate.unchecked += 1,
            }
        }
        Self {
            key,
            tasks,
            total_cost_usd: rows
                .iter()
                .any(|row| row.cost_usd.is_some())
                .then(|| known_costs.sum()),
            tasks_without_cost: tasks - costs.len() as u64,
            median_cost_usd: median(costs),
            tasks_without_turns: tasks - turns.len() as u64,
            median_turns: median(turns),
            median_wall_ms: median(rows.iter().map(|row| as_f64(row.wall_ms)).collect()),
            total_tokens: rows
                .iter()
                .any(|row| row.tokens.is_some())
                .then(|| known_tokens.sum()),
            unknown_cost_turns: rows
                .iter()
                .map(|row| u64::from(row.unknown_cost_turns))
                .sum(),
            unknown_token_turns: rows
                .iter()
                .map(|row| u64::from(row.unknown_token_turns))
                .sum(),
            gate_share: GateShares {
                passed_first_time: share(gate.passed_first_time, tasks),
                passed_after_fix: share(gate.passed_after_fix, tasks),
                failed: share(gate.failed, tasks),
                unchecked: share(gate.unchecked, tasks),
            },
            gate,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        model: Option<&str>,
        cost: Option<f64>,
        unknown: u32,
        check: Option<TaskCheckOutcome>,
    ) -> TaskOutcomeRow {
        TaskOutcomeRow {
            run_id: RunId::new_v7(),
            plan_id: PlanId::new_v7(),
            task_id: TaskId::new_v7(),
            driver: "claude".to_owned(),
            model: model.map(str::to_owned),
            category: "implementation".to_owned(),
            check_outcome: check,
            ended_at: UnixMillis(1),
            turn_rows: 1 + unknown,
            cost_usd: cost,
            unknown_cost_turns: unknown,
            turns: Some(4),
            unknown_turn_count_turns: 0,
            tokens: None,
            unknown_token_turns: 1,
            wall_ms: 1_000,
        }
    }

    #[test]
    fn unknown_costs_stay_out_of_medians() {
        let rows = [
            row(Some("opus"), Some(1.0), 0, Some(TaskCheckOutcome::Passed)),
            row(
                Some("opus"),
                Some(3.0),
                0,
                Some(TaskCheckOutcome::PassedAfterFix),
            ),
            row(Some("opus"), Some(0.5), 1, Some(TaskCheckOutcome::Failed)),
            row(None, None, 1, None),
        ];
        let summary = TaskOutcomeSummary::from_rows(UnixMillis(0), UnixMillis(2), None, &rows);
        let totals = &summary.totals;
        assert_eq!(totals.tasks, 4);
        assert_eq!(totals.median_cost_usd, Some(2.0));
        assert_eq!(totals.tasks_without_cost, 2);
        assert_eq!(totals.total_cost_usd, Some(4.5));
        assert_eq!(totals.total_tokens, None);
        assert_eq!(totals.gate.unchecked, 1);
        assert!((totals.gate_share.passed_first_time - 0.25).abs() < f64::EPSILON);
        let models: Vec<_> = summary
            .models
            .iter()
            .map(|g| (g.key.as_deref(), g.tasks))
            .collect();
        assert_eq!(models, [(Some("opus"), 3), (None, 1)]);
        assert_eq!(summary.models.get(1).and_then(|g| g.median_cost_usd), None);
    }

    #[test]
    fn every_stored_form_parses_back() {
        for kind in TaskTurnKind::ALL {
            assert_eq!(kind.as_str().parse::<TaskTurnKind>().ok(), Some(*kind));
        }
        for ending in AttemptEnding::ALL {
            assert_eq!(ending.as_str().parse::<AttemptEnding>().ok(), Some(*ending));
        }
        for outcome in TaskCheckOutcome::ALL {
            assert_eq!(
                outcome.as_str().parse::<TaskCheckOutcome>().ok(),
                Some(outcome)
            );
        }
        assert!("nope".parse::<TurnOutcome>().is_err());
    }

    #[test]
    fn the_stored_form_is_the_wire_form() -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_string(&TaskTurnKind::ValidationFix)?,
            "\"validation_fix\""
        );
        assert_eq!(
            serde_json::to_string(&TaskCheckOutcome::PassedAfterFix)?,
            "\"passed_after_fix\""
        );
        Ok(())
    }
}
