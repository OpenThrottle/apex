//! Chains: optional groups of loops, worked in order and optionally stacked (OT plan 01a25266,
//! which supersedes plan 5d8063eb's single loop queue). It extends ADR-04's runner with sequencing
//! and uses ADR-25's run target per entry.
//!
//! A chain's entries form a tree (plan 01a25910): each entry has at most one parent, another entry
//! of the same chain, or none and starts from the default branch. An entry starts once its parent
//! is done, on the parent's branch; a failure holds only the entries beneath it; and the chain runs
//! until every entry has settled. [`check_parent`], [`check_tree`], [`ready_entries`],
//! [`held_entries`] and [`tree_progress`] decide that over [`ChainNode`]s. Today's line is the tree
//! where each entry's parent is the one before it.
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
    ChainId, ChatAccess, LoopId, LoopOrigin, LoopState, PlanId, RepositoryId, RunId,
    StatusParseError, UnixMillis,
};

/// The name the migrated single loop queue's chain carries.
pub const MIGRATED_QUEUE_CHAIN_NAME: &str = "Queue";

/// Where a chain as a whole is.
///
/// `Idle` has never run or ran out of entries; `Running` starts every ready entry
/// ([`ready_entries`]) as it becomes ready; `Pausing` lets the running entries finish, starts no
/// more, and then becomes `Paused`; `Paused` waits for `start` (also where a restart mid-chain
/// leaves it, where a chain lands when a failure holds every queued entry and nothing runs, and
/// where a delegated chain lands when its parent loop does not auto-start children); `Stopped` was
/// stopped by the user or by a failure under [`OnFailure::Stop`], and waits for `start` too.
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
    /// Let the running entries finish, start no more, then pause.
    Pause,
    /// Stop now: the runner cancels every running entry. The runner also stops the chain this way
    /// when an entry fails under [`OnFailure::Stop`].
    Stop,
    /// The runner found nothing running while pausing, or nothing it may start while a failure
    /// holds the queued entries.
    Halt,
    /// The runner found nothing left queued.
    Drain,
    /// otd started and found the chain mid-run: its running entries were interrupted.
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
    /// Its loop is under way. Any number of a chain's entries run at once, each in its own loop
    /// slot.
    Running,
    /// Its loop completed; later entries may stack on its branch.
    Done,
    /// Its loop failed, was cancelled, or was interrupted by a restart. Never stacked on.
    Failed,
    /// Passed over (its run could not start). Never stacked on: its children start from its own
    /// parent.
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

/// What a chain does when an entry fails. Either way a failed entry is never stacked on, and the
/// entries beneath it wait ([`held_entries`]) until it is retried and done.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OnFailure {
    /// Stop the whole chain (`Stopped`), cancelling every other running entry; the user starts it
    /// again.
    #[default]
    Stop,
    /// Hold only the failed entry's subtree; other branches carry on (plan 01a25910, decision 5).
    Skip,
}

impl OnFailure {
    pub const ALL: [Self; 2] = [Self::Stop, Self::Skip];

    /// A chain's policy when nobody picked one: `Stop` for a stacked chain, whose later entries
    /// build on the earlier ones' branches, and `Skip` for an unstacked one, whose plans are
    /// independent, so one failure does not cancel the others.
    #[must_use]
    pub const fn default_for(stack: bool) -> Self {
        if stack { Self::Stop } else { Self::Skip }
    }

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
///
/// On the wire `onFailure` may be left out: it is then [`OnFailure::default_for`] `stack`, and
/// not chosen. `stack` left out is on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "ChainSettingsWire")]
pub struct ChainSettings {
    /// Each plan's branch starts from its parent's branch in this chain ([`stack_base`], and its
    /// draft pull request targets it); off, every plan starts from the default branch. On by
    /// default.
    pub stack: bool,
    pub on_failure: OnFailure,
    /// Whether `on_failure` was picked (given when the chain was made, or set since). While it
    /// is not, it is the default for `stack` and follows it ([`Self::set_stack`]); once picked it
    /// is kept.
    pub on_failure_chosen: bool,
    /// The agent driver each of its loops uses; `None` takes the plan's run config, then the
    /// default.
    pub driver: Option<String>,
    /// The model each of its loops is pinned to, unless the plan's run config pins one (which
    /// always wins, as for any run); `None` takes the plan's run config, else routing.
    pub model: Option<String>,
    /// The effort each of its loops' turns use, in the driver's vocabulary, unless the plan's run
    /// config pins one; `None` takes the plan's, else the routed one, else the driver's default.
    pub effort: Option<String>,
    /// Rank its entries by origin alone and enqueue them in tree order, instead of longest
    /// critical path first (OT plan 01a2678b, decision 4). Off by default.
    pub keep_order: bool,
}

impl Default for ChainSettings {
    fn default() -> Self {
        Self::stacked(true)
    }
}

impl ChainSettings {
    /// The defaults for a chain that stacks or not: its `on_failure` is the default for `stack`.
    #[must_use]
    pub const fn stacked(stack: bool) -> Self {
        Self {
            stack,
            on_failure: OnFailure::default_for(stack),
            on_failure_chosen: false,
            driver: None,
            model: None,
            effort: None,
            keep_order: false,
        }
    }

    /// Whether `on_failure` is kept whatever `stack` becomes: it was picked, or it is not the
    /// default for `stack` (settings built in code with a policy set but not marked chosen).
    #[must_use]
    pub fn on_failure_is_chosen(&self) -> bool {
        self.on_failure_chosen || self.on_failure != OnFailure::default_for(self.stack)
    }

    /// Switch stacking; an `on_failure` nobody picked follows it.
    pub fn set_stack(&mut self, stack: bool) {
        let chosen = self.on_failure_is_chosen();
        self.stack = stack;
        self.on_failure_chosen = chosen;
        if !chosen {
            self.on_failure = OnFailure::default_for(stack);
        }
    }

    /// Pick the failure policy: it is kept from now on, whatever `stack` becomes.
    pub const fn set_on_failure(&mut self, on_failure: OnFailure) {
        self.on_failure = on_failure;
        self.on_failure_chosen = true;
    }
}

/// [`ChainSettings`] as a client may send it, with `stack` and `onFailure` optional.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChainSettingsWire {
    #[serde(default)]
    stack: Option<bool>,
    #[serde(default)]
    on_failure: Option<OnFailure>,
    #[serde(default)]
    on_failure_chosen: Option<bool>,
    #[serde(default)]
    driver: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    keep_order: bool,
}

impl From<ChainSettingsWire> for ChainSettings {
    fn from(wire: ChainSettingsWire) -> Self {
        let stack = wire.stack.unwrap_or(true);
        let (on_failure, on_failure_chosen) = match wire.on_failure {
            Some(on_failure) => (on_failure, wire.on_failure_chosen.unwrap_or(true)),
            None => (OnFailure::default_for(stack), false),
        };
        Self {
            stack,
            on_failure,
            on_failure_chosen,
            driver: wire.driver,
            model: wire.model,
            effort: wire.effort,
            keep_order: wire.keep_order,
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
    /// The entry it stacks on, by plan, always in the same chain; `None` starts from the default
    /// branch. It starts once that entry is done.
    #[serde(default)]
    pub parent_plan_id: Option<PlanId>,
    /// Its place among its siblings (the entries with the same parent): lower runs first.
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

/// What [`line_stack_base`] needs to know about an earlier entry of the same chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackSlot {
    pub plan_id: PlanId,
    pub state: ChainEntryState,
    /// The repository it runs in (ADR-25's run target), when it resolves to one.
    pub repository_id: Option<RepositoryId>,
}

/// The line model's base: the plan whose branch an entry starts from, given the entries before it
/// in its chain's order. `None` means the repository's default branch. Stacking never crosses
/// chains. Kept for the store and runner until they record each entry's parent; the tree's base
/// is [`stack_base`].
///
/// With `stack` off, always `None`. Otherwise the last earlier entry in the same repository that
/// is done, or that is queued or running and so expected to be done by then (a prediction; when
/// the runner asks, every earlier entry has finished). A failed or skipped entry is never stacked
/// on, so after a skip the next plan stacks on the last completed one. An entry whose repository
/// does not resolve never stacks.
#[must_use]
pub fn line_stack_base(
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

/// What the tree functions need to know about one entry of a chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainNode {
    pub plan_id: PlanId,
    /// The entry it stacks on; `None` starts from the default branch.
    pub parent_plan_id: Option<PlanId>,
    /// Its order among its siblings.
    pub position: i64,
    pub state: ChainEntryState,
    /// The repository it runs in (ADR-25's run target), when it resolves to one.
    pub repository_id: Option<RepositoryId>,
}

impl ChainNode {
    /// The node of `entry`, given the repository its plan runs in.
    #[must_use]
    pub const fn of(entry: &ChainEntry, repository_id: Option<RepositoryId>) -> Self {
        Self {
            plan_id: entry.plan_id,
            parent_plan_id: entry.parent_plan_id,
            position: entry.position,
            state: entry.state,
            repository_id,
        }
    }
}

fn node(nodes: &[ChainNode], plan_id: PlanId) -> Option<&ChainNode> {
    nodes.iter().find(|n| n.plan_id == plan_id)
}

/// The node `plan_id` starts after: its parent, passing over skipped ones (a skipped entry has
/// nothing to stack on, so its children go on from its own parent, as a line did after a skip).
/// `None` starts from the default branch. A parent that is not in `nodes`, or a cycle, ends the
/// walk as if there were no parent; [`check_tree`] rejects both.
fn effective_parent(nodes: &[ChainNode], plan_id: PlanId) -> Option<&ChainNode> {
    let mut parent_id = node(nodes, plan_id)?.parent_plan_id;
    for _ in 0..nodes.len() {
        let parent = node(nodes, parent_id?)?;
        if parent.state != ChainEntryState::Skipped {
            return Some(parent);
        }
        parent_id = parent.parent_plan_id;
    }
    None
}

/// Every ancestor of `plan_id`, nearest first; stops at a missing parent or a cycle.
fn ancestors(nodes: &[ChainNode], plan_id: PlanId) -> Vec<&ChainNode> {
    let mut out: Vec<&ChainNode> = Vec::new();
    let mut parent_id = node(nodes, plan_id).and_then(|n| n.parent_plan_id);
    while let Some(parent) = parent_id.and_then(|id| node(nodes, id)) {
        if parent.plan_id == plan_id || out.iter().any(|seen| seen.plan_id == parent.plan_id) {
            break;
        }
        out.push(parent);
        parent_id = parent.parent_plan_id;
    }
    out
}

/// The plan whose branch an entry starts from in the tree: its parent's (passing over skipped
/// parents), never a sibling's. `None` means the repository's default branch.
///
/// With `stack` off, always `None`. Otherwise the parent, when it runs in the same repository and
/// is done, or queued or running and so expected to be done by the time the entry starts (a
/// prediction). A failed parent is never stacked on. An entry whose repository does not resolve,
/// or whose parent runs elsewhere, starts from the default branch.
#[must_use]
pub fn stack_base(stack: bool, nodes: &[ChainNode], plan_id: PlanId) -> Option<PlanId> {
    if !stack {
        return None;
    }
    let repository_id = node(nodes, plan_id)?.repository_id?;
    effective_parent(nodes, plan_id)
        .filter(|parent| {
            parent.repository_id == Some(repository_id)
                && matches!(
                    parent.state,
                    ChainEntryState::Done | ChainEntryState::Running | ChainEntryState::Queued
                )
        })
        .map(|parent| parent.plan_id)
}

/// The plans in tree order: depth first from the roots, siblings by position (then plan id, so the
/// order is stable). A line comes out in its order. Nodes no root reaches (a cycle, or a parent
/// that is not in `nodes`) follow, in position order.
#[must_use]
pub fn tree_order(nodes: &[ChainNode]) -> Vec<PlanId> {
    let mut sorted: Vec<&ChainNode> = nodes.iter().collect();
    sorted.sort_by_key(|n| (n.position, n.plan_id));
    let mut out: Vec<PlanId> = Vec::with_capacity(nodes.len());
    let mut stack: Vec<PlanId> = sorted
        .iter()
        .filter(|n| n.parent_plan_id.is_none())
        .rev()
        .map(|n| n.plan_id)
        .collect();
    while let Some(plan_id) = stack.pop() {
        if out.contains(&plan_id) {
            continue;
        }
        out.push(plan_id);
        stack.extend(
            sorted
                .iter()
                .filter(|n| n.parent_plan_id == Some(plan_id))
                .rev()
                .map(|n| n.plan_id),
        );
    }
    for n in sorted {
        if !out.contains(&n.plan_id) {
            out.push(n.plan_id);
        }
    }
    out
}

/// The queued entries that may start now, in [`tree_order`]: those with no parent, and those whose
/// parent is done (passing over skipped parents). Entries side by side all start, as slots allow.
#[must_use]
pub fn ready_entries(nodes: &[ChainNode]) -> Vec<PlanId> {
    tree_order(nodes)
        .into_iter()
        .filter(|&plan_id| {
            node(nodes, plan_id).is_some_and(|n| n.state == ChainEntryState::Queued)
                && effective_parent(nodes, plan_id)
                    .is_none_or(|parent| parent.state == ChainEntryState::Done)
        })
        .collect()
}

/// A plan's estimated wall time in milliseconds: its unresolved tasks times the repository's
/// median time per completed task (OT plan 01a2678b, decision 1). Saturates.
#[must_use]
pub const fn plan_estimate(unresolved_tasks: u64, per_task_ms: u64) -> u64 {
    unresolved_tasks.saturating_mul(per_task_ms)
}

/// The estimate of the longest path from `plan_id` down through its *queued* descendants: its own
/// `estimate` plus the largest path among its queued children (OT plan 01a2678b, decision 2).
/// Children follow [`effective_parent`], so a skipped parent is passed over. A descendant that is
/// not queued (done, running, failed or skipped) counts zero and so does everything beneath it.
/// A cycle or a missing parent ends the walk.
#[must_use]
pub fn critical_path(
    nodes: &[ChainNode],
    estimate: impl Fn(PlanId) -> u64,
    plan_id: PlanId,
) -> u64 {
    fn walk(
        nodes: &[ChainNode],
        estimate: &impl Fn(PlanId) -> u64,
        plan_id: PlanId,
        seen: &mut Vec<PlanId>,
    ) -> u64 {
        seen.push(plan_id);
        let below = nodes
            .iter()
            .filter(|n| {
                n.state == ChainEntryState::Queued
                    && !seen.contains(&n.plan_id)
                    && effective_parent(nodes, n.plan_id).is_some_and(|p| p.plan_id == plan_id)
            })
            .map(|n| n.plan_id)
            .collect::<Vec<_>>()
            .into_iter()
            .map(|child| walk(nodes, estimate, child, seen))
            .max()
            .unwrap_or(0);
        seen.pop();
        estimate(plan_id).saturating_add(below)
    }
    walk(nodes, &estimate, plan_id, &mut Vec::new())
}

/// How far apart two origins' priority bands are in [`slot_priority`].
const SLOT_BAND: i64 = 1 << 40;
/// The longest critical path [`slot_priority`] tells apart (ms); longer ones count as this.
/// Half a band, so a path never carries a priority into another origin's band.
const SLOT_PATH_CAP_MS: u64 = 1 << 39;

/// The `plan_run` job priority of an entry; lower is claimed first (OT plan 01a2678b,
/// decision 3). The origin's [`LoopOrigin::slot_rank`] dominates: every user priority sorts before
/// every agent priority. Within an origin a longer critical path sorts earlier. `None` (a chain
/// that keeps its order, decision 4) is the origin's rank alone, as before. The path is clamped
/// to [`SLOT_PATH_CAP_MS`], so no input overflows or crosses into another origin's band.
#[must_use]
pub fn slot_priority(origin: LoopOrigin, critical_path_ms: Option<u64>) -> i64 {
    let rank = origin.slot_rank();
    let Some(path) = critical_path_ms else {
        return rank;
    };
    let capped = i64::try_from(path.min(SLOT_PATH_CAP_MS)).unwrap_or(0);
    rank.saturating_mul(SLOT_BAND).saturating_sub(capped)
}

/// [`ready_entries`] with the longest critical path first (`paths` gives each entry's, in ms; an
/// entry it does not list counts zero); [`tree_order`] breaks ties (OT plan 01a2678b, decisions
/// 3 and 4).
#[must_use]
pub fn ranked_ready_entries(nodes: &[ChainNode], paths: &[(PlanId, u64)]) -> Vec<PlanId> {
    let path_of = |id: PlanId| {
        paths
            .iter()
            .find(|(p, _)| *p == id)
            .map_or(0, |(_, ms)| *ms)
    };
    let mut ready = ready_entries(nodes);
    // Stable sort: equal paths keep tree order.
    ready.sort_by_key(|&id| std::cmp::Reverse(path_of(id)));
    ready
}

/// The queued entries a failure holds, in [`tree_order`]: those with a failed ancestor. Only the
/// failed entry's subtree is held; other branches carry on.
#[must_use]
pub fn held_entries(nodes: &[ChainNode]) -> Vec<PlanId> {
    tree_order(nodes)
        .into_iter()
        .filter(|&plan_id| {
            node(nodes, plan_id).is_some_and(|n| n.state == ChainEntryState::Queued)
                && ancestors(nodes, plan_id)
                    .iter()
                    .any(|a| a.state == ChainEntryState::Failed)
        })
        .collect()
}

/// Where a chain's tree of entries is, whatever the chain's own [`ChainState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TreeProgress {
    /// Entries are queued and none has started yet.
    NotStarted,
    /// An entry is running or may start now. A chain stays here until every entry has settled or
    /// is held, even while a failure holds one branch.
    Running,
    /// Nothing runs or may start, but queued entries wait beneath a failure: the user must retry
    /// or remove it.
    Held,
    /// Every entry has finished (done, failed or skipped), or there are none.
    Settled,
}

/// The tree's [`TreeProgress`].
#[must_use]
pub fn tree_progress(nodes: &[ChainNode]) -> TreeProgress {
    if nodes.iter().all(|n| n.state.is_finished()) {
        return TreeProgress::Settled;
    }
    if nodes.iter().any(|n| n.state == ChainEntryState::Running) {
        return TreeProgress::Running;
    }
    if nodes.iter().all(|n| n.state == ChainEntryState::Queued) {
        return TreeProgress::NotStarted;
    }
    if ready_entries(nodes).is_empty() {
        TreeProgress::Held
    } else {
        TreeProgress::Running
    }
}

/// Where a plan (or chain) that an entry's loop delegated is, as its chain counts it (plan
/// 01a25910, decisions 3-6). Delegated work is a node directly beneath its delegator: it runs
/// alongside it, never holds the entries stacked on it, and keeps the chain running until it has
/// settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DelegatedProgress {
    /// Waiting for a slot or running (a chain: running or pausing).
    Running,
    /// Held until the user starts it: a proposal, because the delegator's auto-start children
    /// is off, or work the user held back.
    Paused,
    /// Finished with nothing left to do.
    Done,
    /// Failed or stopped (a chain: stopped, or finished with a failed entry). It holds nothing,
    /// but waits for the user, who can resume it.
    Failed,
}

impl DelegatedProgress {
    /// A delegated loop's progress, from its state.
    #[must_use]
    pub const fn of_loop(state: LoopState) -> Self {
        match state {
            LoopState::Waiting | LoopState::Running => Self::Running,
            LoopState::Paused => Self::Paused,
            LoopState::Done => Self::Done,
            LoopState::Failed | LoopState::Stopped => Self::Failed,
        }
    }

    /// A delegated chain's progress, from its state and whether any of its entries failed or
    /// is still queued.
    #[must_use]
    pub const fn of_chain(state: ChainState, any_failed: bool, any_queued: bool) -> Self {
        match state {
            ChainState::Running | ChainState::Pausing => Self::Running,
            ChainState::Paused => Self::Paused,
            ChainState::Stopped => Self::Failed,
            ChainState::Idle if any_failed => Self::Failed,
            // Idle with queued entries never ran: it waits to be started.
            ChainState::Idle if any_queued => Self::Paused,
            ChainState::Idle => Self::Done,
        }
    }

    /// Whether it has settled: done or failed. Until every delegated node has, its chain runs.
    #[must_use]
    pub const fn is_settled(self) -> bool {
        matches!(self, Self::Done | Self::Failed)
    }

    /// Whether it waits for the user: it failed, or it is held as a proposal.
    #[must_use]
    pub const fn needs_you(self) -> bool {
        matches!(self, Self::Paused | Self::Failed)
    }
}

/// What the tree functions need to know about one piece of delegated work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DelegatedNode {
    /// The entry whose loop delegated it; it is drawn directly beneath that entry.
    pub delegated_by: PlanId,
    pub progress: DelegatedProgress,
}

/// The chain's [`TreeProgress`] counting its delegated work too (decision 6): while any delegated
/// node is unsettled the chain is `Running`, even when its own entries have all settled or are
/// held. Delegated work never changes which entries are ready or held (decisions 4 and 5).
#[must_use]
pub fn chain_progress(nodes: &[ChainNode], delegated: &[DelegatedNode]) -> TreeProgress {
    if delegated.iter().any(|d| !d.progress.is_settled()) {
        return TreeProgress::Running;
    }
    tree_progress(nodes)
}

/// Whether the chain waits for the user: an entry failed (holding its subtree, if any), or a
/// delegated node failed or is held as a proposal (decision 5).
#[must_use]
pub fn tree_needs_you(nodes: &[ChainNode], delegated: &[DelegatedNode]) -> bool {
    nodes.iter().any(|n| n.state == ChainEntryState::Failed)
        || delegated.iter().any(|d| d.progress.needs_you())
}

/// `Ok` when `plan_id` may have `parent` as its parent in `chain_id`, whose entries are `nodes`:
/// the parent must be another entry of the same chain (a plan from another chain is not among
/// `nodes`), and not `plan_id` itself or one of its descendants, which would make a cycle. `None`
/// (start from the default branch) is always allowed. Checks adding an entry and re-parenting one.
pub fn check_parent(
    chain_id: ChainId,
    nodes: &[ChainNode],
    plan_id: PlanId,
    parent: Option<PlanId>,
) -> Result<(), ChainRefusal> {
    let Some(parent_plan_id) = parent else {
        return Ok(());
    };
    if node(nodes, parent_plan_id).is_none() {
        return Err(ChainRefusal::ParentNotInChain {
            chain_id,
            plan_id,
            parent_plan_id,
        });
    }
    let cycle = parent_plan_id == plan_id
        || ancestors(nodes, parent_plan_id)
            .iter()
            .any(|a| a.plan_id == plan_id);
    if cycle {
        return Err(ChainRefusal::ParentCycle {
            chain_id,
            plan_id,
            parent_plan_id,
        });
    }
    Ok(())
}

/// `Ok` when `nodes` form a tree: every parent is an entry of `chain_id` itself and no entry is
/// its own ancestor. The first offending entry, in position order, is refused.
pub fn check_tree(chain_id: ChainId, nodes: &[ChainNode]) -> Result<(), ChainRefusal> {
    let mut sorted: Vec<&ChainNode> = nodes.iter().collect();
    sorted.sort_by_key(|n| (n.position, n.plan_id));
    for n in sorted {
        check_parent(chain_id, nodes, n.plan_id, n.parent_plan_id)?;
    }
    Ok(())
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
    /// An entry of the chain is running, so the chain cannot be deleted.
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
    /// An entry's parent must be another entry of the same chain.
    #[error(
        "plan {parent_plan_id} is not in chain {chain_id}, so plan {plan_id} cannot stack on it"
    )]
    ParentNotInChain {
        chain_id: ChainId,
        plan_id: PlanId,
        parent_plan_id: PlanId,
    },
    /// The parent is the entry itself or stacks beneath it.
    #[error(
        "plan {plan_id} cannot stack on plan {parent_plan_id} in chain {chain_id}: it would stack on itself"
    )]
    ParentCycle {
        chain_id: ChainId,
        plan_id: PlanId,
        parent_plan_id: PlanId,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    mod ordering {
        use super::*;

        fn n(
            id: PlanId,
            parent: Option<PlanId>,
            position: i64,
            state: ChainEntryState,
        ) -> ChainNode {
            ChainNode {
                plan_id: id,
                parent_plan_id: parent,
                position,
                state,
                repository_id: None,
            }
        }

        fn ids<const N: usize>() -> [PlanId; N] {
            std::array::from_fn(|_| PlanId::new_v7())
        }

        const Q: ChainEntryState = ChainEntryState::Queued;

        #[test]
        fn a_short_root_with_a_long_stack_outranks_a_medium_root() {
            let [short, long, medium] = ids();
            let nodes = [
                n(medium, None, 0, Q),
                n(short, None, 1, Q),
                n(long, Some(short), 0, Q),
            ];
            let est = |id: PlanId| {
                if id == short {
                    10
                } else if id == long {
                    100
                } else {
                    60
                }
            };
            let paths: Vec<_> = [medium, short]
                .iter()
                .map(|&id| (id, critical_path(&nodes, est, id)))
                .collect();
            assert_eq!(paths, [(medium, 60), (short, 110)]);
            assert_eq!(ranked_ready_entries(&nodes, &paths), [short, medium]);
        }

        #[test]
        fn done_or_failed_subtrees_add_nothing() {
            let [root, done, failed, held, live] = ids();
            let nodes = [
                n(root, None, 0, Q),
                n(done, Some(root), 0, ChainEntryState::Done),
                n(failed, Some(root), 1, ChainEntryState::Failed),
                n(held, Some(failed), 0, Q),
                n(live, Some(root), 2, Q),
            ];
            assert_eq!(critical_path(&nodes, |_| 10, root), 20);
        }

        #[test]
        fn a_skipped_parent_is_passed_over() {
            let [root, skipped, child] = ids();
            let nodes = [
                n(root, None, 0, Q),
                n(skipped, Some(root), 0, ChainEntryState::Skipped),
                n(child, Some(skipped), 0, Q),
            ];
            assert_eq!(critical_path(&nodes, |_| 5, root), 10);
        }

        #[test]
        fn a_cycle_or_missing_parent_ends_the_walk() {
            let [a, b, lost] = ids();
            let nodes = [
                n(a, Some(b), 0, Q),
                n(b, Some(a), 1, Q),
                n(lost, Some(PlanId::new_v7()), 2, Q),
            ];
            assert_eq!(critical_path(&nodes, |_| 3, a), 6);
            assert_eq!(critical_path(&nodes, |_| 3, lost), 3);
        }

        #[test]
        fn ties_keep_tree_order() {
            let [a, b, c] = ids();
            let nodes = [n(c, None, 2, Q), n(b, None, 1, Q), n(a, None, 0, Q)];
            let paths = [(a, 7), (b, 7), (c, 7)];
            assert_eq!(ranked_ready_entries(&nodes, &paths), [a, b, c]);
        }

        #[test]
        fn user_priorities_sort_before_agent_ones() {
            let samples = [None, Some(0), Some(1), Some(1 << 39), Some(u64::MAX)];
            for user in samples {
                for agent in samples {
                    assert!(
                        slot_priority(LoopOrigin::User, user)
                            < slot_priority(LoopOrigin::Agent, agent),
                        "{user:?} vs {agent:?}"
                    );
                }
            }
            assert!(
                slot_priority(LoopOrigin::User, Some(9)) < slot_priority(LoopOrigin::User, Some(2))
            );
            assert!(
                slot_priority(LoopOrigin::Agent, Some(9))
                    < slot_priority(LoopOrigin::Agent, Some(2))
            );
        }

        #[test]
        fn none_is_todays_slot_rank_and_the_estimate_saturates() {
            for origin in [LoopOrigin::User, LoopOrigin::Agent] {
                assert_eq!(slot_priority(origin, None), origin.slot_rank());
            }
            assert_eq!(plan_estimate(u64::MAX, 2), u64::MAX);
            assert_eq!(plan_estimate(3, 1000), 3000);
        }
    }

    #[test]
    fn an_unstacked_chain_skips_on_failure_by_default_and_a_stacked_one_stops() {
        assert_eq!(ChainSettings::default().on_failure, OnFailure::Stop);
        assert_eq!(ChainSettings::stacked(true).on_failure, OnFailure::Stop);
        assert_eq!(ChainSettings::stacked(false).on_failure, OnFailure::Skip);
        assert!(!ChainSettings::stacked(false).on_failure_chosen);
    }

    #[test]
    fn settings_without_on_failure_take_the_default_for_stack() -> serde_json::Result<()> {
        let unstacked: ChainSettings = serde_json::from_str(r#"{"stack": false}"#)?;
        assert_eq!(unstacked, ChainSettings::stacked(false));
        let stacked: ChainSettings = serde_json::from_str(r#"{"stack": true, "model": "m"}"#)?;
        assert_eq!(stacked.on_failure, OnFailure::Stop);
        assert!(!stacked.on_failure_chosen);
        let empty: ChainSettings = serde_json::from_str("{}")?;
        assert_eq!(empty, ChainSettings::default());
        Ok(())
    }

    #[test]
    fn an_explicit_on_failure_is_kept_and_marked_chosen() -> serde_json::Result<()> {
        let stop: ChainSettings = serde_json::from_str(r#"{"stack": false, "onFailure": "STOP"}"#)?;
        assert_eq!(stop.on_failure, OnFailure::Stop);
        assert!(stop.on_failure_chosen);
        let skip: ChainSettings = serde_json::from_str(r#"{"stack": true, "onFailure": "SKIP"}"#)?;
        assert_eq!(skip.on_failure, OnFailure::Skip);
        assert!(skip.on_failure_chosen);
        // A round trip keeps whether it was chosen.
        let default = ChainSettings::stacked(false);
        let back: ChainSettings = serde_json::from_str(&serde_json::to_string(&default)?)?;
        assert_eq!(back, default);
        Ok(())
    }

    #[test]
    fn keep_order_is_off_when_the_wire_leaves_it_out() -> Result<(), serde_json::Error> {
        let settings: ChainSettings = serde_json::from_str(r#"{"stack":true}"#)?;
        assert!(!settings.keep_order);
        let settings: ChainSettings = serde_json::from_str(r#"{"keepOrder":true}"#)?;
        assert!(settings.keep_order);
        let back: ChainSettings = serde_json::from_str(&serde_json::to_string(&settings)?)?;
        assert!(back.keep_order);
        Ok(())
    }

    #[test]
    fn the_default_policy_follows_stack_until_one_is_picked() {
        let mut settings = ChainSettings::default();
        settings.set_stack(false);
        assert_eq!(settings.on_failure, OnFailure::Skip);
        settings.set_stack(true);
        assert_eq!(settings.on_failure, OnFailure::Stop);

        settings.set_on_failure(OnFailure::Stop);
        settings.set_stack(false);
        assert_eq!(settings.on_failure, OnFailure::Stop);
        assert!(settings.on_failure_chosen);

        // A policy set in code that differs from the default counts as picked.
        let mut built = ChainSettings {
            on_failure: OnFailure::Skip,
            ..ChainSettings::default()
        };
        built.set_stack(false);
        built.set_stack(true);
        assert_eq!(built.on_failure, OnFailure::Skip);
    }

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
    fn line_stacking_skips_failed_and_other_repositories() {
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
        assert_eq!(
            line_stack_base(true, Some(repo), &earlier),
            Some(done.plan_id)
        );
        assert_eq!(line_stack_base(false, Some(repo), &earlier), None);
        assert_eq!(line_stack_base(true, None, &earlier), None);
        assert_eq!(line_stack_base(true, Some(repo), &[]), None);
        let queued = slot(ChainEntryState::Queued, Some(repo));
        assert_eq!(
            line_stack_base(true, Some(repo), &[done, queued]),
            Some(queued.plan_id),
            "a queued entry before it is expected to complete first"
        );
    }

    /// A tree built from `(parent index, position, state)` rows, all in one repository.
    fn tree(
        rows: &[(Option<usize>, i64, ChainEntryState)],
    ) -> (Vec<ChainNode>, Vec<PlanId>, RepositoryId) {
        let repo = RepositoryId::new_v7();
        let ids: Vec<PlanId> = rows.iter().map(|_| PlanId::new_v7()).collect();
        let nodes = rows
            .iter()
            .zip(&ids)
            .map(|(&(parent, position, state), &plan_id)| ChainNode {
                plan_id,
                parent_plan_id: parent.map(|i| ids[i]),
                position,
                state,
                repository_id: Some(repo),
            })
            .collect();
        (nodes, ids, repo)
    }

    #[test]
    fn several_roots_off_main_start_together() {
        use ChainEntryState::{Done, Queued, Running};
        // a, b and c start from main; d stacks on b.
        let (mut nodes, ids, _) = tree(&[
            (None, 2, Queued),
            (None, 1, Queued),
            (None, 3, Queued),
            (Some(1), 1, Queued),
        ]);
        assert_eq!(tree_order(&nodes), [ids[1], ids[3], ids[0], ids[2]]);
        assert_eq!(ready_entries(&nodes), [ids[1], ids[0], ids[2]]);
        assert_eq!(tree_progress(&nodes), TreeProgress::NotStarted);
        for id in [ids[0], ids[1], ids[2]] {
            assert_eq!(
                stack_base(true, &nodes, id),
                None,
                "a root starts from main"
            );
        }
        assert_eq!(stack_base(true, &nodes, ids[3]), Some(ids[1]));

        nodes[1].state = Running;
        assert_eq!(ready_entries(&nodes), [ids[0], ids[2]]);
        assert_eq!(tree_progress(&nodes), TreeProgress::Running);
        nodes[1].state = Done;
        assert_eq!(ready_entries(&nodes), [ids[3], ids[0], ids[2]]);
    }

    #[test]
    fn a_depth_of_three_stacks_on_each_parent_in_turn() {
        use ChainEntryState::{Done, Queued};
        // root → mid → leaf, and a sibling of mid that must not be stacked on by leaf.
        let (mut nodes, ids, _) = tree(&[
            (None, 1, Queued),
            (Some(0), 1, Queued),
            (Some(1), 1, Queued),
            (Some(0), 2, Queued),
        ]);
        assert_eq!(tree_order(&nodes), [ids[0], ids[1], ids[2], ids[3]]);
        assert_eq!(ready_entries(&nodes), [ids[0]]);
        assert_eq!(stack_base(true, &nodes, ids[1]), Some(ids[0]));
        assert_eq!(stack_base(true, &nodes, ids[2]), Some(ids[1]));
        assert_eq!(
            stack_base(true, &nodes, ids[3]),
            Some(ids[0]),
            "a sibling's base is the parent, never the sibling before it"
        );
        assert_eq!(stack_base(false, &nodes, ids[2]), None);

        nodes[0].state = Done;
        assert_eq!(ready_entries(&nodes), [ids[1], ids[3]]);
        nodes[1].state = Done;
        assert_eq!(ready_entries(&nodes), [ids[2], ids[3]]);
        for n in &mut nodes {
            n.state = Done;
        }
        assert_eq!(tree_progress(&nodes), TreeProgress::Settled);
        assert_eq!(tree_progress(&[]), TreeProgress::Settled);
    }

    #[test]
    fn a_failure_holds_only_its_subtree() {
        use ChainEntryState::{Done, Failed, Queued, Running};
        // a failed; b and its child c are held beneath it. d, another root, carries on.
        let (mut nodes, ids, _) = tree(&[
            (None, 1, Failed),
            (Some(0), 1, Queued),
            (Some(1), 1, Queued),
            (None, 2, Running),
            (Some(3), 1, Queued),
        ]);
        assert_eq!(held_entries(&nodes), [ids[1], ids[2]]);
        assert_eq!(ready_entries(&nodes), Vec::<PlanId>::new());
        assert_eq!(
            stack_base(true, &nodes, ids[1]),
            None,
            "never on a failed branch"
        );
        assert_eq!(
            tree_progress(&nodes),
            TreeProgress::Running,
            "running until every entry has settled"
        );

        nodes[3].state = Done;
        assert_eq!(ready_entries(&nodes), [ids[4]]);
        nodes[4].state = Done;
        assert_eq!(tree_progress(&nodes), TreeProgress::Held);

        // A retry queues the failed entry again and releases its subtree.
        nodes[0].state = Queued;
        assert_eq!(held_entries(&nodes), Vec::<PlanId>::new());
        assert_eq!(ready_entries(&nodes), [ids[0]]);
        assert_eq!(tree_progress(&nodes), TreeProgress::Running);

        // A failed leaf holds nothing, and the chain settles.
        let (leaf, _, _) = tree(&[(None, 1, Done), (Some(0), 1, Failed)]);
        assert_eq!(held_entries(&leaf), Vec::<PlanId>::new());
        assert_eq!(tree_progress(&leaf), TreeProgress::Settled);
    }

    #[test]
    fn delegated_work_runs_alongside_and_keeps_the_chain_running() {
        use ChainEntryState::{Done, Queued};
        use DelegatedProgress as D;
        // a is done and delegated work beneath it is still running; b stacks on a.
        let (mut nodes, ids, _) = tree(&[(None, 1, Done), (Some(0), 1, Queued)]);
        let mut delegated = [DelegatedNode {
            delegated_by: ids[0],
            progress: D::Running,
        }];
        assert_eq!(
            ready_entries(&nodes),
            [ids[1]],
            "a stacked entry waits for its parent only, not the parent's delegated work"
        );
        nodes[1].state = Done;
        assert_eq!(tree_progress(&nodes), TreeProgress::Settled);
        assert_eq!(
            chain_progress(&nodes, &delegated),
            TreeProgress::Running,
            "the chain runs until its delegated work settles"
        );
        assert!(!tree_needs_you(&nodes, &delegated));

        // A failed delegated plan holds nothing, but waits for the user.
        delegated[0].progress = D::Failed;
        assert_eq!(chain_progress(&nodes, &delegated), TreeProgress::Settled);
        assert!(tree_needs_you(&nodes, &delegated));
        nodes[1].state = Queued;
        assert_eq!(ready_entries(&nodes), [ids[1]]);
        assert_eq!(held_entries(&nodes), Vec::<PlanId>::new());

        // A proposal is unsettled and waits for the user.
        delegated[0].progress = D::Paused;
        assert_eq!(chain_progress(&nodes, &delegated), TreeProgress::Running);
        assert!(tree_needs_you(&nodes, &delegated));
    }

    #[test]
    fn delegated_progress_from_loops_and_chains() {
        use DelegatedProgress as D;
        let loops = [
            (LoopState::Paused, D::Paused),
            (LoopState::Waiting, D::Running),
            (LoopState::Running, D::Running),
            (LoopState::Done, D::Done),
            (LoopState::Failed, D::Failed),
            (LoopState::Stopped, D::Failed),
        ];
        for (state, progress) in loops {
            assert_eq!(D::of_loop(state), progress, "{state}");
        }
        assert_eq!(D::of_chain(ChainState::Running, true, true), D::Running);
        assert_eq!(D::of_chain(ChainState::Pausing, false, true), D::Running);
        assert_eq!(D::of_chain(ChainState::Paused, false, true), D::Paused);
        assert_eq!(D::of_chain(ChainState::Stopped, false, false), D::Failed);
        assert_eq!(D::of_chain(ChainState::Idle, true, false), D::Failed);
        assert_eq!(D::of_chain(ChainState::Idle, false, true), D::Paused);
        assert_eq!(D::of_chain(ChainState::Idle, false, false), D::Done);
        assert!(D::Done.is_settled() && D::Failed.is_settled());
        assert!(!D::Running.is_settled() && !D::Paused.is_settled());
    }

    #[test]
    fn a_line_behaves_as_today() {
        use ChainEntryState::{Done, Failed, Queued, Running, Skipped};
        // Today's stacked chain: each entry's parent is the one before it.
        let (mut nodes, ids, repo) = tree(&[
            (None, 1, Queued),
            (Some(0), 1, Queued),
            (Some(1), 1, Queued),
            (Some(2), 1, Queued),
        ]);
        assert_eq!(tree_order(&nodes), ids);
        // One at a time, in order, each on the branch before it.
        for i in 0..ids.len() {
            assert_eq!(ready_entries(&nodes), [ids[i]]);
            let earlier: Vec<StackSlot> = nodes[..i]
                .iter()
                .map(|n| StackSlot {
                    plan_id: n.plan_id,
                    state: n.state,
                    repository_id: n.repository_id,
                })
                .collect();
            assert_eq!(
                stack_base(true, &nodes, ids[i]),
                line_stack_base(true, Some(repo), &earlier),
                "entry {i}"
            );
            nodes[i].state = Running;
            assert_eq!(ready_entries(&nodes), Vec::<PlanId>::new());
            nodes[i].state = Done;
        }
        assert_eq!(tree_progress(&nodes), TreeProgress::Settled);

        // A skipped entry is passed over: the next stacks on the last completed one.
        nodes[1].state = Skipped;
        nodes[2].state = Queued;
        nodes[3].state = Queued;
        assert_eq!(ready_entries(&nodes), [ids[2]]);
        assert_eq!(stack_base(true, &nodes, ids[2]), Some(ids[0]));

        // A failure stops the rest of the line, as `OnFailure::Stop` did.
        nodes[1].state = Failed;
        assert_eq!(held_entries(&nodes), [ids[2], ids[3]]);
        assert_eq!(tree_progress(&nodes), TreeProgress::Held);
    }

    #[test]
    fn a_parent_in_another_repository_is_not_stacked_on() {
        use ChainEntryState::{Done, Queued};
        let (mut nodes, ids, _) = tree(&[(None, 1, Done), (Some(0), 1, Queued)]);
        nodes[0].repository_id = Some(RepositoryId::new_v7());
        assert_eq!(stack_base(true, &nodes, ids[1]), None);
        assert_eq!(
            ready_entries(&nodes),
            [ids[1]],
            "it still waits for its parent"
        );
        nodes[1].repository_id = None;
        assert_eq!(stack_base(true, &nodes, ids[1]), None);
    }

    #[test]
    fn cycles_and_parents_from_another_chain_are_rejected() {
        use ChainEntryState::Queued;
        let chain_id = ChainId::new_v7();
        let (nodes, ids, _) = tree(&[
            (None, 1, Queued),
            (Some(0), 1, Queued),
            (Some(1), 1, Queued),
        ]);
        assert_eq!(check_tree(chain_id, &nodes), Ok(()));
        assert_eq!(check_parent(chain_id, &nodes, ids[2], None), Ok(()));
        assert_eq!(check_parent(chain_id, &nodes, ids[2], Some(ids[0])), Ok(()));

        let cycle = |plan_id, parent_plan_id| {
            Err(ChainRefusal::ParentCycle {
                chain_id,
                plan_id,
                parent_plan_id,
            })
        };
        assert_eq!(
            check_parent(chain_id, &nodes, ids[0], Some(ids[2])),
            cycle(ids[0], ids[2]),
            "a descendant"
        );
        assert_eq!(
            check_parent(chain_id, &nodes, ids[1], Some(ids[1])),
            cycle(ids[1], ids[1]),
            "itself"
        );

        // A plan that is an entry of another chain is not among this chain's nodes.
        let (other_chain, other_ids, _) = tree(&[(None, 1, Queued)]);
        assert_eq!(
            check_parent(chain_id, &nodes, ids[2], Some(other_ids[0])),
            Err(ChainRefusal::ParentNotInChain {
                chain_id,
                plan_id: ids[2],
                parent_plan_id: other_ids[0],
            })
        );
        let mut mixed = nodes.clone();
        mixed[1].parent_plan_id = Some(other_chain[0].plan_id);
        assert_eq!(
            check_tree(chain_id, &mixed),
            Err(ChainRefusal::ParentNotInChain {
                chain_id,
                plan_id: ids[1],
                parent_plan_id: other_ids[0],
            })
        );

        // A stored cycle is refused, and the read functions still terminate on it.
        let mut looped = nodes;
        looped[0].parent_plan_id = Some(ids[2]);
        assert!(matches!(
            check_tree(chain_id, &looped),
            Err(ChainRefusal::ParentCycle { .. })
        ));
        assert_eq!(tree_order(&looped).len(), 3);
        assert_eq!(ready_entries(&looped), Vec::<PlanId>::new());
        assert_eq!(held_entries(&looped), Vec::<PlanId>::new());
    }

    #[test]
    fn an_entry_without_a_parent_reads_from_older_json() -> Result<(), serde_json::Error> {
        let entry = ChainEntry {
            chain_id: ChainId::new_v7(),
            plan_id: PlanId::new_v7(),
            parent_plan_id: Some(PlanId::new_v7()),
            position: 1,
            state: ChainEntryState::Queued,
            loop_id: None,
            run_id: None,
            branch: None,
            base_branch: None,
            base_plan_id: None,
            pr_number: None,
            pr_url: None,
            failure_reason: None,
            interrupted_at: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            started_at: None,
            finished_at: None,
        };
        let mut json = serde_json::to_value(&entry)?;
        assert!(json["parentPlanId"].is_string());
        if let Some(object) = json.as_object_mut() {
            object.remove("parentPlanId");
        }
        let read: ChainEntry = serde_json::from_value(json)?;
        assert_eq!(read.parent_plan_id, None);
        assert_eq!(ChainNode::of(&read, None).parent_plan_id, None);
        Ok(())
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
