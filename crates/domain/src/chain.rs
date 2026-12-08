//! Chains: optional ordered groups of loops, worked one after another and optionally stacked (OT
//! plan 01a25266, which supersedes plan 5d8063eb's single loop queue). It extends ADR-04's runner
//! with sequencing and uses ADR-25's run target per entry.
//!
//! A daemon holds any number of chains. Each entry is a plan, at most once per chain, with its own
//! state; the chain has a state of its own and settings its loops run with. A loop exists on its
//! own ([`crate::Loop`]); a chain only wraps loops, and its entry records the loop it started.
//! Every legal move of either state machine is decided here, by [`ChainState::apply`] and
//! [`ChainEntryState::can_become`], so the store only asks and writes. Stacking (which branch an
//! entry starts from) is [`stack_base`], shared by the read that predicts it and the runner that
//! acts on it, and only ever looks inside one chain.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{
    ChainId, ChatAccess, LoopId, LoopOrigin, PlanId, RepositoryId, RunId, StatusParseError,
    UnixMillis,
};

/// The name the migrated single loop queue's chain carries.
pub const MIGRATED_QUEUE_CHAIN_NAME: &str = "Queue";

/// Where a chain as a whole is.
///
/// `Idle` has never run or ran out of entries; `Running` works its entries in order; `Pausing`
/// finishes the entry in hand and then becomes `Paused`; `Paused` waits for `start` (also where a
/// restart mid-chain leaves it, and where a delegated chain lands when its parent loop does not
/// auto-start children); `Stopped` was stopped by the user or by a failure under
/// [`OnFailure::Stop`], and waits for `start` too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChainState {
    Idle,
    Running,
    Pausing,
    Paused,
    Stopped,
}

/// Something that moves a chain's state: the user's (or a delegating agent's) `start`, `pause`
/// and `stop`, and the runner's `halt`, `drain` and `interrupt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChainCommand {
    /// Run (or resume) the chain. From `Pausing` it cancels the pause.
    Start,
    /// Finish the entry in hand, then pause.
    Pause,
    /// Stop now: the runner cancels the entry in hand. The runner also stops the chain this way
    /// when an entry fails under [`OnFailure::Stop`].
    Stop,
    /// The runner reached an entry boundary while pausing (or halted for its own reasons).
    Halt,
    /// The runner found nothing left queued.
    Drain,
    /// otd started and found the chain mid-run: the entry in hand was interrupted.
    Interrupt,
}

impl ChainCommand {
    /// Every command, in declaration order.
    pub const ALL: [Self; 6] = [
        Self::Start,
        Self::Pause,
        Self::Stop,
        Self::Halt,
        Self::Drain,
        Self::Interrupt,
    ];
}

impl ChainState {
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

    /// The state `command` moves the chain to, or `None` when it may not. Repeating a command
    /// the state already reflects (`start` while running, `pause` while pausing or paused, `stop`
    /// while stopped) is allowed and changes nothing; an `interrupt` of a chain that was not
    /// mid-run changes nothing either. Rules that need more than the state (nothing queued, a stop
    /// still pending) are the store's.
    #[must_use]
    pub const fn next(self, command: ChainCommand) -> Option<Self> {
        use ChainState::{Idle, Paused, Pausing, Running, Stopped};
        match (command, self) {
            (ChainCommand::Start, _) => Some(Running),
            (ChainCommand::Pause, Running | Pausing) => Some(Pausing),
            (ChainCommand::Pause, Paused) => Some(Paused),
            (ChainCommand::Stop, Running | Pausing | Paused | Stopped) => Some(Stopped),
            (ChainCommand::Halt | ChainCommand::Interrupt, Running | Pausing) => Some(Paused),
            (ChainCommand::Drain, Running | Pausing) => Some(Idle),
            (ChainCommand::Interrupt, state @ (Idle | Paused | Stopped)) => Some(state),
            _ => None,
        }
    }

    /// [`Self::next`], or the refusal naming the chain and the move.
    pub const fn apply(
        self,
        chain_id: ChainId,
        command: ChainCommand,
    ) -> Result<Self, ChainRefusal> {
        match self.next(command) {
            Some(next) => Ok(next),
            None => Err(ChainRefusal::IllegalTransition {
                chain_id,
                from: self,
                command,
            }),
        }
    }
}

impl FromStr for ChainState {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

impl fmt::Display for ChainState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where one entry of a chain is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChainEntryState {
    /// Waiting its turn. Only a queued entry can be removed or reordered.
    Queued,
    /// Its loop is under way. At most one entry of a chain runs at a time.
    Running,
    /// Its loop completed; later entries may stack on its branch.
    Done,
    /// Its loop failed, was cancelled, or was interrupted by a restart. Never stacked on.
    Failed,
    /// Passed over (under [`OnFailure::Skip`], or because there was nothing to run). Never
    /// stacked on.
    Skipped,
}

impl ChainEntryState {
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

    /// Whether the entry keeps its plan from any other loop or chain: `Queued`, `Running`, or
    /// `Failed` (it waits for a retry). `Done` and `Skipped` release the plan.
    #[must_use]
    pub const fn holds_plan(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Failed)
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
    pub const fn check(
        self,
        chain_id: ChainId,
        plan_id: PlanId,
        to: Self,
    ) -> Result<(), ChainRefusal> {
        if self.can_become(to) {
            Ok(())
        } else {
            Err(ChainRefusal::IllegalEntryTransition {
                chain_id,
                plan_id,
                from: self,
                to,
            })
        }
    }
}

impl FromStr for ChainEntryState {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

impl fmt::Display for ChainEntryState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What a chain does when an entry fails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OnFailure {
    /// Stop the chain (`Stopped`); the user starts it again.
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

/// How a chain works its entries, and the defaults its loops start with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainSettings {
    /// Each plan's branch starts from the last completed plan's branch in this chain (and its
    /// draft pull request targets it); off, every plan starts from the default branch. On by
    /// default.
    pub stack: bool,
    pub on_failure: OnFailure,
    /// The agent driver each of its loops uses; `None` takes the plan's run config, then the
    /// default.
    pub driver: Option<String>,
    /// The model each of its loops is pinned to, unless the plan's run config pins one (which
    /// always wins, as for any run); `None` takes the plan's run config, else routing.
    pub model: Option<String>,
    /// The effort each of its loops' turns use, in the driver's vocabulary, unless the plan's run
    /// config pins one; `None` takes the plan's, else the routed one, else the driver's default.
    pub effort: Option<String>,
}

impl Default for ChainSettings {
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

/// An ordered group of loops.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chain {
    pub id: ChainId,
    /// What the user (or the delegating agent) called it.
    pub name: String,
    pub state: ChainState,
    pub settings: ChainSettings,
    /// Who made it: the user, or an agent delegating from a running loop.
    pub origin: LoopOrigin,
    /// The loop that delegated it, while that loop exists. A delegated chain counts as one child
    /// of it, whatever its length. Deleting the parent unlinks the chain.
    pub parent_loop_id: Option<LoopId>,
    /// The most its loops' agents may do: a delegated chain's parent's access, which its loops
    /// never exceed. `None` for a user's chain (each plan's run config decides).
    #[serde(default)]
    pub access_cap: Option<ChatAccess>,
    /// When `stop` found an entry running; the runner cancels that entry's loop and clears it
    /// once the entry has settled.
    pub stop_requested_at: Option<UnixMillis>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// One plan in a chain. The chain and the plan are its key: a plan is in a chain at most once.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainEntry {
    pub chain_id: ChainId,
    pub plan_id: PlanId,
    /// Its place in the chain: the chain runs the lowest queued position next.
    pub position: i64,
    pub state: ChainEntryState,
    /// The loop it started; a retry is a new attempt of the same loop.
    pub loop_id: Option<LoopId>,
    /// The attempt it produced (its latest, after a retry).
    pub run_id: Option<RunId>,
    /// The branch its loop works on.
    pub branch: Option<String>,
    /// The branch its loop started from, recorded when it started: the stacked-on plan's branch,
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

/// What [`stack_base`] needs to know about an earlier entry of the same chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackSlot {
    pub plan_id: PlanId,
    pub state: ChainEntryState,
    /// The repository it runs in (ADR-25's run target), when it resolves to one.
    pub repository_id: Option<RepositoryId>,
}

/// The plan whose branch an entry starts from, given the entries before it in its chain's order:
/// `None` means the repository's default branch. Stacking never crosses chains.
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
                    ChainEntryState::Done | ChainEntryState::Running | ChainEntryState::Queued
                )
        })
        .map(|slot| slot.plan_id)
}

/// Why a chain refused a request that was otherwise well formed. The store raises it, the API
/// carries it as a conflict, and a client switches on `kind`.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ChainRefusal {
    #[error("chain {chain_id} cannot {command:?} while {from}")]
    IllegalTransition {
        chain_id: ChainId,
        from: ChainState,
        command: ChainCommand,
    },
    #[error("plan {plan_id} cannot go from {from} to {to} in chain {chain_id}")]
    IllegalEntryTransition {
        chain_id: ChainId,
        plan_id: PlanId,
        from: ChainEntryState,
        to: ChainEntryState,
    },
    #[error("plan {plan_id} is already in chain {chain_id}")]
    AlreadyInChain { chain_id: ChainId, plan_id: PlanId },
    /// Only a queued entry can be removed or reordered.
    #[error("plan {plan_id} is {state} in chain {chain_id}: only queued plans can be changed")]
    NotQueued {
        chain_id: ChainId,
        plan_id: PlanId,
        state: ChainEntryState,
    },
    #[error("chain {chain_id} has no queued plan to start")]
    NothingQueued { chain_id: ChainId },
    /// Another entry of the chain is already running; one runs at a time per chain.
    #[error("plan {plan_id} is already running in chain {chain_id}")]
    AnotherRunning { chain_id: ChainId, plan_id: PlanId },
    /// An entry can only start running while its chain is running.
    #[error("chain {chain_id} is {state}, not running")]
    ChainNotRunning {
        chain_id: ChainId,
        state: ChainState,
    },
    /// A stop is still being carried out: the stopped entry has not settled yet.
    #[error("chain {chain_id} is still stopping plan {plan_id}")]
    StopPending { chain_id: ChainId, plan_id: PlanId },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_round_trip_and_match_serde() -> Result<(), Box<dyn std::error::Error>> {
        for state in ChainState::ALL {
            assert_eq!(state.as_str().parse::<ChainState>()?, state);
            assert_eq!(serde_json::to_string(&state)?, format!("\"{state}\""));
        }
        for state in ChainEntryState::ALL {
            assert_eq!(state.as_str().parse::<ChainEntryState>()?, state);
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
    fn the_chain_state_machine() {
        use ChainCommand::{Drain, Halt, Interrupt, Pause, Start, Stop};
        use ChainState::{Idle, Paused, Pausing, Running, Stopped};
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
        let chain_id = ChainId::new_v7();
        for from in ChainState::ALL {
            for command in ChainCommand::ALL {
                let expected = legal
                    .iter()
                    .find(|(f, c, _)| *f == from && *c == command)
                    .map(|(_, _, to)| *to);
                match expected {
                    Some(to) => {
                        assert_eq!(from.apply(chain_id, command), Ok(to), "{from} {command:?}");
                    }
                    None => assert_eq!(
                        from.apply(chain_id, command),
                        Err(ChainRefusal::IllegalTransition {
                            chain_id,
                            from,
                            command
                        }),
                        "{from} {command:?}"
                    ),
                }
            }
        }
    }

    #[test]
    fn the_entry_state_machine() {
        use ChainEntryState::{Done, Failed, Queued, Running, Skipped};
        let legal = [
            (Queued, Running),
            (Queued, Skipped),
            (Running, Done),
            (Running, Failed),
            (Running, Skipped),
            (Failed, Queued),
            (Skipped, Queued),
        ];
        for from in ChainEntryState::ALL {
            for to in ChainEntryState::ALL {
                assert_eq!(
                    from.can_become(to),
                    legal.contains(&(from, to)),
                    "{from} -> {to}"
                );
            }
        }
        let (chain_id, plan_id) = (ChainId::new_v7(), PlanId::new_v7());
        assert_eq!(
            Done.check(chain_id, plan_id, Queued),
            Err(ChainRefusal::IllegalEntryTransition {
                chain_id,
                plan_id,
                from: Done,
                to: Queued
            })
        );
    }

    #[test]
    fn queued_running_and_failed_entries_hold_their_plan() {
        let holding: Vec<_> = ChainEntryState::ALL
            .into_iter()
            .filter(|s| s.holds_plan())
            .collect();
        assert_eq!(
            holding,
            [
                ChainEntryState::Queued,
                ChainEntryState::Running,
                ChainEntryState::Failed
            ]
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
        let done = slot(ChainEntryState::Done, Some(repo));
        let failed = slot(ChainEntryState::Failed, Some(repo));
        let elsewhere = slot(ChainEntryState::Done, Some(other));
        let skipped = slot(ChainEntryState::Skipped, Some(repo));
        let earlier = [done, failed, elsewhere, skipped];
        assert_eq!(stack_base(true, Some(repo), &earlier), Some(done.plan_id));
        assert_eq!(stack_base(false, Some(repo), &earlier), None);
        assert_eq!(stack_base(true, None, &earlier), None);
        assert_eq!(stack_base(true, Some(repo), &[]), None);
        let queued = slot(ChainEntryState::Queued, Some(repo));
        assert_eq!(
            stack_base(true, Some(repo), &[done, queued]),
            Some(queued.plan_id),
            "a queued entry before it is expected to complete first"
        );
    }

    #[test]
    fn a_refusal_is_tagged_on_the_wire() -> Result<(), serde_json::Error> {
        let chain_id = ChainId::new_v7();
        let refusal = ChainRefusal::IllegalTransition {
            chain_id,
            from: ChainState::Idle,
            command: ChainCommand::Pause,
        };
        let json = serde_json::to_value(&refusal)?;
        assert_eq!(json["kind"], "illegalTransition");
        assert_eq!(json["chainId"], chain_id.to_string());
        assert_eq!(json["from"], "IDLE");
        assert_eq!(json["command"], "pause");
        assert_eq!(serde_json::from_value::<ChainRefusal>(json)?, refusal);
        Ok(())
    }
}
