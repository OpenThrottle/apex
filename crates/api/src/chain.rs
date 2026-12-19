//! Loops and chains on the wire (OT plan 01a25266): a chain read whole with what a card needs per
//! entry, and the patches that change a chain's or a loop's settings.

use ot_domain::{
    Chain, ChainEntry, ChainId, ChainNode, DelegatedNode, DelegatedProgress, Loop, LoopId,
    LoopRefusal, OnFailure, Patch, PlanId, PlanQueue, PlanRun, RepositoryId, RunId, RunStatus,
    TreeProgress, WorkStatus, chain_progress, tree_needs_you, tree_order,
};
use serde::{Deserialize, Serialize};

/// A chain as a panel shows it, in one call: the chain, its settings, and its entries in order,
/// each joined with what a card needs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainDetail {
    #[serde(flatten)]
    pub chain: Chain,
    /// In chain order.
    pub entries: Vec<ChainItem>,
    /// What its entries' loops delegated, each a node directly beneath its delegator (plan
    /// 01a25910, decision 3), oldest first.
    #[serde(default)]
    pub delegated: Vec<DelegatedItem>,
}

impl ChainDetail {
    /// The first entry running now, in chain order, if any; several may run at once.
    #[must_use]
    pub fn running(&self) -> Option<&ChainItem> {
        self.entries
            .iter()
            .find(|item| item.entry.state == ot_domain::ChainEntryState::Running)
    }

    /// The entry the runner starts next: the first queued one.
    #[must_use]
    pub fn next_queued(&self) -> Option<&ChainItem> {
        self.entries
            .iter()
            .find(|item| item.entry.state == ot_domain::ChainEntryState::Queued)
    }

    /// Its entries as the tree functions see them.
    #[must_use]
    pub fn nodes(&self) -> Vec<ChainNode> {
        self.entries
            .iter()
            .map(|item| ChainNode::of(&item.entry, item.repository_id))
            .collect()
    }

    /// Its delegated work as the tree functions see it.
    #[must_use]
    pub fn delegated_nodes(&self) -> Vec<DelegatedNode> {
        self.delegated
            .iter()
            .map(|item| DelegatedNode {
                delegated_by: item.delegated_by,
                progress: item.progress,
            })
            .collect()
    }

    /// Where its tree is, delegated work included: `Running` until every entry and every
    /// delegated node has settled or is held (decision 6).
    #[must_use]
    pub fn progress(&self) -> TreeProgress {
        chain_progress(&self.nodes(), &self.delegated_nodes())
    }

    /// Whether it waits for the user: a failed entry, or delegated work that failed or waits as
    /// a proposal (decision 5).
    #[must_use]
    pub fn needs_you(&self) -> bool {
        tree_needs_you(&self.nodes(), &self.delegated_nodes())
    }

    /// The entry of `plan_id`, if it is in the chain.
    #[must_use]
    pub fn entry(&self, plan_id: PlanId) -> Option<&ChainItem> {
        self.entries
            .iter()
            .find(|item| item.entry.plan_id == plan_id)
    }

    /// The entries stacked directly on `parent` (`None`: those that start from `main`), in
    /// sibling order.
    #[must_use]
    pub fn children(&self, parent: Option<PlanId>) -> Vec<&ChainItem> {
        let mut children: Vec<&ChainItem> = self
            .entries
            .iter()
            .filter(|item| item.entry.parent_plan_id == parent)
            .collect();
        children.sort_by_key(|item| (item.entry.position, item.entry.plan_id));
        children
    }

    /// The chain read as a tree: every entry depth first from the ones that start from `main`,
    /// siblings in order, each with its depth (0 for a root). A line comes out in its order, each
    /// entry one deeper than the last.
    #[must_use]
    pub fn tree(&self) -> Vec<ChainTreeRow<'_>> {
        tree_order(&self.nodes())
            .into_iter()
            .filter_map(|plan_id| {
                let item = self.entry(plan_id)?;
                Some(ChainTreeRow {
                    depth: self.depth(plan_id),
                    item,
                })
            })
            .collect()
    }

    /// How many ancestors `plan_id` has in the chain: 0 for an entry that starts from `main`.
    /// A parent missing from the chain ends the walk, and so does a cycle.
    fn depth(&self, plan_id: PlanId) -> usize {
        let mut depth = 0;
        let mut at = self
            .entry(plan_id)
            .and_then(|item| item.entry.parent_plan_id);
        while let Some(parent) = at {
            if depth >= self.entries.len() {
                break;
            }
            let Some(item) = self.entry(parent) else {
                break;
            };
            depth += 1;
            at = item.entry.parent_plan_id;
        }
        depth
    }
}

/// One entry of [`ChainDetail::tree`] with its depth beneath `main`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainTreeRow<'a> {
    /// 0 for an entry that starts from `main`, 1 for one stacked on such an entry, and so on.
    pub depth: usize,
    pub item: &'a ChainItem,
}

/// One plan of a chain given as a tree (`chain.create` and `chain.delegate`'s `tree`): the plan
/// and the plan it stacks on, which must come before it in the same list. `None` starts it from
/// `main`. Siblings run in the order they are given.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainPlan {
    pub plan_id: PlanId,
    #[serde(default)]
    pub parent_plan_id: Option<PlanId>,
}

impl ChainPlan {
    /// A plan that starts from `main`.
    #[must_use]
    pub const fn root(plan_id: PlanId) -> Self {
        Self {
            plan_id,
            parent_plan_id: None,
        }
    }

    /// A plan stacked on `parent`.
    #[must_use]
    pub const fn under(plan_id: PlanId, parent: PlanId) -> Self {
        Self {
            plan_id,
            parent_plan_id: Some(parent),
        }
    }
}

/// Work an entry's loop delegated, shown as a node directly beneath that entry and marked
/// "delegated by" it. It runs alongside its delegator, holds nothing when it fails, and keeps the
/// chain running until it settles.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegatedItem {
    /// The entry whose loop delegated it.
    pub delegated_by: PlanId,
    /// That entry's loop: the delegated work's parent loop.
    pub parent_loop_id: LoopId,
    /// A loop of one plan, or a chain.
    pub work: DelegatedWork,
    /// The plan's title, or the chain's name.
    pub title: String,
    pub progress: DelegatedProgress,
    /// Why a delegated loop failed or was stopped.
    pub failure_reason: Option<String>,
}

/// What an entry's loop delegated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DelegatedWork {
    /// A loop of one plan.
    Loop { loop_id: LoopId, plan_id: PlanId },
    /// A chain of plans: one node, whatever its length.
    Chain { chain_id: ChainId },
}

/// One chain entry with its plan's title, category, status and task counts, its run's status,
/// the repository it runs in and the plan it stacks on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainItem {
    #[serde(flatten)]
    pub entry: ChainEntry,
    pub title: String,
    pub category: String,
    pub plan_status: WorkStatus,
    /// The plan's tasks that are `COMPLETED`.
    pub tasks_done: u32,
    pub tasks_total: u32,
    /// The repository a run of it uses (ADR-25's run target); `None` when it does not resolve.
    pub repository_id: Option<RepositoryId>,
    /// The status of [`ChainEntry::run_id`]'s run.
    pub run_status: Option<RunStatus>,
    /// The plan whose branch it starts from: the recorded base once it started, else the
    /// prediction ([`ot_domain::stack_base`]: its parent's branch, within this chain only). `None`
    /// means the default branch.
    pub stacks_on: Option<PlanId>,
}

/// A loop that was started (or started again) and the attempt it began.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopStarted {
    #[serde(rename = "loop")]
    pub looped: Loop,
    /// Its new attempt as created: `QUEUED` for a loop slot, never re-read.
    pub run: PlanRun,
}

/// What `loop.startMany` did with one plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopStartOutcome {
    pub plan_id: PlanId,
    #[serde(flatten)]
    pub result: LoopStartResult,
}

/// Started (running, or waiting for a slot at `queued`) or refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "result",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LoopStartResult {
    /// The loop began its attempt. `queued` is its place in the slot line, or `None` when it got
    /// a slot at once.
    Started {
        started: Box<LoopStarted>,
        #[serde(default)]
        queued: Option<PlanQueue>,
    },
    /// The plan already has an active loop or a chain entry holding it: nothing was started.
    AlreadyQueued,
    /// The loop's rules refused the start.
    Refused { refusal: LoopRefusal },
    /// The start failed for another reason (no run target, say); `message` says why.
    Failed { message: String },
}

/// A loop an agent delegated (or the user proposed under a parent): the child, and its first
/// attempt when it started at once. `run` is `None` when the parent's auto-start children is off
/// and the child landed `PAUSED` as a proposal; `loop.resume` starts it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopDelegated {
    #[serde(rename = "loop")]
    pub looped: Loop,
    pub run: Option<PlanRun>,
}

/// What a loop delegated: its child loops (those no chain of it started) and its child chains,
/// oldest first. A delegated chain is one child, whatever its length; its loops are in its
/// entries.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopChildren {
    pub loops: Vec<Loop>,
    pub chains: Vec<ChainDetail>,
}

impl LoopChildren {
    /// How many children a stop with its children would stop: loops running, waiting or paused
    /// (a proposal), and chains running, pausing or paused. "Also stop N children" counts these.
    #[must_use]
    pub fn stoppable(&self) -> usize {
        let loops = self
            .loops
            .iter()
            .filter(|item| item.state.is_active() || item.state == ot_domain::LoopState::Paused)
            .count();
        let chains = self
            .chains
            .iter()
            .filter(|chain| {
                matches!(
                    chain.chain.state,
                    ot_domain::ChainState::Running
                        | ot_domain::ChainState::Pausing
                        | ot_domain::ChainState::Paused
                )
            })
            .count();
        loops + chains
    }
}

/// One loop as the Loops view lists it: the loop, its plan's title and task counts, its latest
/// attempt and the chain that started it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopItem {
    #[serde(rename = "loop")]
    pub looped: Loop,
    pub title: String,
    /// The plan's tasks that are `COMPLETED`.
    pub tasks_done: u32,
    pub tasks_total: u32,
    /// How many attempts it has made.
    pub attempts: u32,
    /// Its latest attempt and that attempt's status.
    pub run_id: Option<RunId>,
    pub run_status: Option<RunStatus>,
    /// The chain whose entry started it; `None` for a loop on its own.
    pub chain_id: Option<ChainId>,
    /// The repository its plan runs in, as [`ChainItem::repository_id`].
    #[serde(default)]
    pub repository_id: Option<RepositoryId>,
}

/// Every loop and chain the Loops view draws, in one call (`loop.overview`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopsOverview {
    /// How many loops may run at once (`loops.maxConcurrent`).
    pub max_concurrent: u32,
    /// The active loops (running or waiting for a slot), in slot order as `loop.active` gives.
    pub active: Vec<LoopItem>,
    /// The paused loops (proposed children, or loops held back), oldest first.
    pub paused: Vec<LoopItem>,
    /// The latest finished loops (done, failed or stopped), the most recently finished first.
    pub recent: Vec<LoopItem>,
    /// Every chain, oldest first, as `chain.list` gives.
    pub chains: Vec<ChainDetail>,
}

impl LoopsOverview {
    /// The loops running now: the slots in use.
    #[must_use]
    pub fn slots_in_use(&self) -> usize {
        self.active
            .iter()
            .filter(|item| item.looped.state == ot_domain::LoopState::Running)
            .count()
    }

    /// The loops waiting for a slot.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.active
            .iter()
            .filter(|item| item.looped.state == ot_domain::LoopState::Waiting)
            .count()
    }
}

/// How many finished loops `loop.overview` lists when it is not told.
pub const RECENT_LOOPS_DEFAULT: u32 = 20;
/// The most finished loops `loop.overview` lists.
pub const RECENT_LOOPS_MAX: u32 = 100;

/// A change to a chain's settings; absent fields stay as they are, and `null` clears `driver`,
/// `model` or `effort` back to the default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChainSettingsPatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub stack: Option<bool>,
    #[serde(default)]
    pub on_failure: Option<OnFailure>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub driver: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub model: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub effort: Patch<String>,
    #[serde(default)]
    pub keep_order: Option<bool>,
}

/// A change to a loop's settings; absent fields stay as they are, and `null` clears `driver`,
/// `model` or `effort` back to the default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopSettingsPatch {
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub driver: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub model: Patch<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub effort: Patch<String>,
    #[serde(default)]
    pub auto_start_children: Option<bool>,
}
