//! Loops and chains on the wire (OT plan 01a25266): a chain read whole with what a card needs per
//! entry, and the patches that change a chain's or a loop's settings.

use ot_domain::{
    Chain, ChainEntry, ChainId, Loop, OnFailure, Patch, PlanId, PlanRun, RepositoryId, RunId,
    RunStatus, WorkStatus,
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
}

impl ChainDetail {
    /// The entry running now, if any.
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
    /// prediction ([`ot_domain::stack_base`], within this chain only). `None` means the default
    /// branch.
    pub stacks_on: Option<PlanId>,
}

/// A loop that was started (or started again) and the attempt it began.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopStarted {
    #[serde(rename = "loop")]
    pub looped: Loop,
    /// Its new attempt, queued for a loop slot.
    pub run: PlanRun,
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
