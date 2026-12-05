//! The loop queue: an ordered list of plans the OT Loop runs one after another, each through the
//! single-plan run path (`run.start`'s run and job). It extends ADR-04's runner with sequencing and
//! uses ADR-25's run target per entry; the decisions are in the OT plan that added it.
//!
//! There is one queue per daemon. Each entry is a plan, at most once, with its own state; the
//! queue has a state of its own and settings every entry runs with. Every legal move of either
//! state machine is decided here, by [`LoopQueueState::apply`] and [`QueueEntryState::can_become`],
//! so the store only asks and writes. Stacking (which branch an entry starts from) is
//! [`stack_base`], shared by the read that predicts it and the runner that acts on it.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{PlanId, RepositoryId, RunId, StatusParseError, UnixMillis};

/// Where the queue as a whole is.
///
/// `Idle` has never run or ran out of entries; `Running` works its entries in order; `Pausing`
/// finishes the entry in hand and then becomes `Paused`; `Paused` waits for `start` (also where a
/// restart mid-loop leaves it); `Stopped` was stopped by the user or by a failure under
/// [`OnFailure::Stop`], and waits for `start` too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LoopQueueState {
    Idle,
    Running,
    Pausing,
    Paused,
    Stopped,
}

/// Something that moves the queue's state: the user's `start`, `pause` and `stop`, and the
/// runner's `halt`, `drain` and `interrupt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QueueCommand {
    /// Run (or resume) the queue. From `Pausing` it cancels the pause.
    Start,
    /// Finish the entry in hand, then pause.
    Pause,
    /// Stop now: the runner cancels the entry in hand. The runner also stops the queue this way
    /// when an entry fails under [`OnFailure::Stop`].
    Stop,
    /// The runner reached an entry boundary while pausing (or halted for its own reasons).
    Halt,
    /// The runner found nothing left queued.
    Drain,
    /// otd started and found the queue mid-loop: the entry in hand was interrupted.
    Interrupt,
}

impl LoopQueueState {
    /// Every state, in declaration order.
    pub const ALL: [Self; 5] = [
        Self::Idle,
        Self::Running,
        Self::Pausing,
        Self::Paused,
        Self::Stopped,
    ];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "IDLE",
            Self::Running => "RUNNING",
            Self::Pausing => "PAUSING",
            Self::Paused => "PAUSED",
            Self::Stopped => "STOPPED",
        }
    }

    /// Whether the runner should be working entries: `Running`, or `Pausing` with one in hand.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Pausing)
    }

    /// The state `command` moves the queue to, or why it may not. Repeating a command the state
    /// already reflects (`start` while running, `pause` while pausing or paused, `stop` while
    /// stopped) is allowed and changes nothing; an `interrupt` of a queue that was not mid-loop
    /// changes nothing either. Rules that need more than the state (nothing queued, a stop still
    /// pending) are the store's.
    pub fn apply(self, command: QueueCommand) -> Result<Self, LoopQueueRefusal> {
        use LoopQueueState::{Idle, Paused, Pausing, Running, Stopped};
        let next = match (command, self) {
            (QueueCommand::Start, _) => Some(Running),
            (QueueCommand::Pause, Running | Pausing) => Some(Pausing),
            (QueueCommand::Pause, Paused) => Some(Paused),
            (QueueCommand::Stop, Running | Pausing | Paused | Stopped) => Some(Stopped),
            (QueueCommand::Halt, Running | Pausing) => Some(Paused),
            (QueueCommand::Drain, Running | Pausing) => Some(Idle),
            (QueueCommand::Interrupt, Running | Pausing) => Some(Paused),
            (QueueCommand::Interrupt, state @ (Idle | Paused | Stopped)) => Some(state),
            _ => None,
        };
        next.ok_or(LoopQueueRefusal::IllegalTransition {
            from: self,
            command,
        })
    }
}

impl FromStr for LoopQueueState {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

impl fmt::Display for LoopQueueState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where one entry of the queue is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum QueueEntryState {
    /// Waiting its turn. Only a queued entry can be removed or reordered.
    Queued,
    /// Its run is under way. At most one entry runs at a time.
    Running,
    /// Its run completed; later entries may stack on its branch.
    Done,
    /// Its run failed, was cancelled, or was interrupted by a restart. Never stacked on.
    Failed,
    /// Passed over (under [`OnFailure::Skip`], or because there was nothing to run). Never
    /// stacked on.
    Skipped,
}

impl QueueEntryState {
    /// Every state, in declaration order.
    pub const ALL: [Self; 5] = [
        Self::Queued,
        Self::Running,
        Self::Done,
        Self::Failed,
        Self::Skipped,
    ];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "QUEUED",
            Self::Running => "RUNNING",
            Self::Done => "DONE",
            Self::Failed => "FAILED",
            Self::Skipped => "SKIPPED",
        }
    }

    /// Whether the entry is over: `Done`, `Failed` or `Skipped`.
    #[must_use]
    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Skipped)
    }

    /// Whether an entry may move from `self` to `to`: queued to running or skipped, running to
    /// done, failed or skipped, and failed or skipped back to queued (a retry). Done is final.
    #[must_use]
    pub const fn can_become(self, to: Self) -> bool {
        matches!(
            (self, to),
            (Self::Queued, Self::Running | Self::Skipped)
                | (Self::Running, Self::Done | Self::Failed | Self::Skipped)
                | (Self::Failed | Self::Skipped, Self::Queued)
        )
    }

    /// `Ok` when [`Self::can_become`] allows the move, else the refusal naming it.
    pub const fn check(self, plan_id: PlanId, to: Self) -> Result<(), LoopQueueRefusal> {
        if self.can_become(to) {
            Ok(())
        } else {
            Err(LoopQueueRefusal::IllegalEntryTransition {
                plan_id,
                from: self,
                to,
            })
        }
    }
}

impl FromStr for QueueEntryState {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

impl fmt::Display for QueueEntryState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the queue does when an entry fails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OnFailure {
    /// Stop the queue (`Stopped`); the user starts it again.
    #[default]
    Stop,
    /// Go on with the next entry, which stacks on the last completed branch, never the failed
    /// one.
    Skip,
}

impl OnFailure {
    pub const ALL: [Self; 2] = [Self::Stop, Self::Skip];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "STOP",
            Self::Skip => "SKIP",
        }
    }
}

impl FromStr for OnFailure {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|value| value.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

/// How every entry of the queue runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopQueueSettings {
    /// Each plan's branch starts from the last completed plan's branch (and its draft pull
    /// request targets it); off, every plan starts from the default branch. On by default.
    pub stack: bool,
    pub on_failure: OnFailure,
    /// The agent driver each run uses; `None` takes the plan's run config, then the default.
    pub driver: Option<String>,
    /// The model each run is pinned to, unless the plan's run config pins one (which always
    /// wins, as for any run); `None` takes the plan's run config, else routing.
    pub model: Option<String>,
    /// The effort each run's turns use, in the driver's vocabulary, unless the plan's run config
    /// pins one; `None` takes the plan's, else the routed one, else the driver's default.
    pub effort: Option<String>,
}

impl Default for LoopQueueSettings {
    fn default() -> Self {
        Self {
            stack: true,
            on_failure: OnFailure::Stop,
            driver: None,
            model: None,
            effort: None,
        }
    }
}

/// One plan in the queue. The plan is its key: a plan is in the queue at most once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueEntry {
    pub plan_id: PlanId,
    /// Its place in the queue: the queue runs the lowest queued position next.
    pub position: i64,
    pub state: QueueEntryState,
    /// The run it produced (its latest, after a retry).
    pub run_id: Option<RunId>,
    /// The branch its run works on.
    pub branch: Option<String>,
    /// The branch its run started from, recorded when it started: the stacked-on plan's branch,
    /// or the repository's default branch.
    pub base_branch: Option<String>,
    /// The plan whose branch it started from; `None` when it started from the default branch
    /// (or has not started).
    pub base_plan_id: Option<PlanId>,
    pub pr_number: Option<i64>,
    pub pr_url: Option<String>,
    /// Why it failed or was skipped.
    pub failure_reason: Option<String>,
    /// When a restart found it running and marked it failed.
    pub interrupted_at: Option<UnixMillis>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
    pub started_at: Option<UnixMillis>,
    pub finished_at: Option<UnixMillis>,
}

/// What [`stack_base`] needs to know about an earlier entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackSlot {
    pub plan_id: PlanId,
    pub state: QueueEntryState,
    /// The repository it runs in (ADR-25's run target), when it resolves to one.
    pub repository_id: Option<RepositoryId>,
}

/// The plan whose branch an entry starts from, given the entries before it in queue order:
/// `None` means the repository's default branch.
///
/// With `stack` off, always `None`. Otherwise the last earlier entry in the same repository that
/// is done, or that is queued or running and so expected to be done by then (a prediction; when
/// the runner asks, every earlier entry has finished). A failed or skipped entry is never stacked
/// on, so after a skip the next plan stacks on the last completed one. An entry whose repository
/// does not resolve never stacks.
#[must_use]
pub fn stack_base(
    stack: bool,
    repository_id: Option<RepositoryId>,
    earlier: &[StackSlot],
) -> Option<PlanId> {
    if !stack {
        return None;
    }
    let repository_id = repository_id?;
    earlier
        .iter()
        .rev()
        .find(|slot| {
            slot.repository_id == Some(repository_id)
                && matches!(
                    slot.state,
                    QueueEntryState::Done | QueueEntryState::Running | QueueEntryState::Queued
                )
        })
        .map(|slot| slot.plan_id)
}

/// Why the queue refused a request that was otherwise well formed. The store raises it, the API
/// carries it as a conflict, and a client switches on `kind`.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LoopQueueRefusal {
    #[error("the loop queue cannot {command:?} while {from}")]
    IllegalTransition {
        from: LoopQueueState,
        command: QueueCommand,
    },
    #[error("plan {plan_id} cannot go from {from} to {to} in the loop queue")]
    IllegalEntryTransition {
        plan_id: PlanId,
        from: QueueEntryState,
        to: QueueEntryState,
    },
    #[error("plan {plan_id} is already in the loop queue")]
    AlreadyQueued { plan_id: PlanId },
    /// Only a queued entry can be removed or reordered.
    #[error("plan {plan_id} is {state} in the loop queue: only queued plans can be changed")]
    NotQueued {
        plan_id: PlanId,
        state: QueueEntryState,
    },
    #[error("the loop queue has no queued plan to start")]
    NothingQueued,
    /// Another entry is already running; one runs at a time.
    #[error("plan {plan_id} is already running in the loop queue")]
    AnotherRunning { plan_id: PlanId },
    /// An entry can only start running while the queue is running.
    #[error("the loop queue is {state}, not running")]
    QueueNotRunning { state: LoopQueueState },
    /// A stop is still being carried out: the stopped entry has not settled yet.
    #[error("the loop queue is still stopping plan {plan_id}")]
    StopPending { plan_id: PlanId },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_round_trip_and_match_serde() -> Result<(), Box<dyn std::error::Error>> {
        for state in LoopQueueState::ALL {
            assert_eq!(state.as_str().parse::<LoopQueueState>()?, state);
            assert_eq!(serde_json::to_string(&state)?, format!("\"{state}\""));
        }
        for state in QueueEntryState::ALL {
            assert_eq!(state.as_str().parse::<QueueEntryState>()?, state);
            assert_eq!(serde_json::to_string(&state)?, format!("\"{state}\""));
        }
        for value in OnFailure::ALL {
            assert_eq!(value.as_str().parse::<OnFailure>()?, value);
            assert_eq!(
                serde_json::to_string(&value)?,
                format!("\"{}\"", value.as_str())
            );
        }
        Ok(())
    }

    #[test]
    fn the_queue_state_machine() {
        use LoopQueueState::{Idle, Paused, Pausing, Running, Stopped};
        use QueueCommand::{Drain, Halt, Interrupt, Pause, Start, Stop};
        let legal = [
            (Idle, Start, Running),
            (Running, Start, Running),
            (Pausing, Start, Running),
            (Paused, Start, Running),
            (Stopped, Start, Running),
            (Running, Pause, Pausing),
            (Pausing, Pause, Pausing),
            (Paused, Pause, Paused),
            (Running, Stop, Stopped),
            (Pausing, Stop, Stopped),
            (Paused, Stop, Stopped),
            (Stopped, Stop, Stopped),
            (Running, Halt, Paused),
            (Pausing, Halt, Paused),
            (Running, Drain, Idle),
            (Pausing, Drain, Idle),
            (Running, Interrupt, Paused),
            (Pausing, Interrupt, Paused),
            (Idle, Interrupt, Idle),
            (Paused, Interrupt, Paused),
            (Stopped, Interrupt, Stopped),
        ];
        for from in LoopQueueState::ALL {
            for command in [Start, Pause, Stop, Halt, Drain, Interrupt] {
                let expected = legal
                    .iter()
                    .find(|(f, c, _)| *f == from && *c == command)
                    .map(|(_, _, to)| *to);
                match expected {
                    Some(to) => assert_eq!(from.apply(command), Ok(to), "{from} {command:?}"),
                    None => assert_eq!(
                        from.apply(command),
                        Err(LoopQueueRefusal::IllegalTransition { from, command }),
                        "{from} {command:?}"
                    ),
                }
            }
        }
    }

    #[test]
    fn the_entry_state_machine() {
        use QueueEntryState::{Done, Failed, Queued, Running, Skipped};
        let legal = [
            (Queued, Running),
            (Queued, Skipped),
            (Running, Done),
            (Running, Failed),
            (Running, Skipped),
            (Failed, Queued),
            (Skipped, Queued),
        ];
        for from in QueueEntryState::ALL {
            for to in QueueEntryState::ALL {
                assert_eq!(
                    from.can_become(to),
                    legal.contains(&(from, to)),
                    "{from} -> {to}"
                );
            }
        }
        let plan_id = PlanId::new_v7();
        assert_eq!(
            Done.check(plan_id, Queued),
            Err(LoopQueueRefusal::IllegalEntryTransition {
                plan_id,
                from: Done,
                to: Queued
            })
        );
    }

    #[test]
    fn stacking_skips_failed_and_other_repositories() {
        let repo = RepositoryId::new_v7();
        let other = RepositoryId::new_v7();
        let slot = |state, repository_id| StackSlot {
            plan_id: PlanId::new_v7(),
            state,
            repository_id,
        };
        let done = slot(QueueEntryState::Done, Some(repo));
        let failed = slot(QueueEntryState::Failed, Some(repo));
        let elsewhere = slot(QueueEntryState::Done, Some(other));
        let skipped = slot(QueueEntryState::Skipped, Some(repo));
        let earlier = [done, failed, elsewhere, skipped];
        assert_eq!(stack_base(true, Some(repo), &earlier), Some(done.plan_id));
        assert_eq!(stack_base(false, Some(repo), &earlier), None);
        assert_eq!(stack_base(true, None, &earlier), None);
        assert_eq!(stack_base(true, Some(repo), &[]), None);
        let queued = slot(QueueEntryState::Queued, Some(repo));
        assert_eq!(
            stack_base(true, Some(repo), &[done, queued]),
            Some(queued.plan_id),
            "a queued entry before it is expected to complete first"
        );
    }

    #[test]
    fn a_refusal_is_tagged_on_the_wire() -> Result<(), serde_json::Error> {
        let refusal = LoopQueueRefusal::IllegalTransition {
            from: LoopQueueState::Idle,
            command: QueueCommand::Pause,
        };
        let json = serde_json::to_value(&refusal)?;
        assert_eq!(json["kind"], "illegalTransition");
        assert_eq!(json["from"], "IDLE");
        assert_eq!(json["command"], "pause");
        assert_eq!(serde_json::from_value::<LoopQueueRefusal>(json)?, refusal);
        Ok(())
    }
}
