//! Loops and chains (OT plan 01a25266): the Loops view's model. A **loop** is one plan worked to a
//! pull request, one attempt at a time; a **chain** is an optional ordered group of loops. Loops
//! run in **slots** (`loops.maxConcurrent`); one beyond them waits for a slot. A running loop's
//! agent may **delegate** child loops and chains, and the user may propose children too.
//!
//! The model holds the daemon's last `loop.overview` (slots, active, paused and recent loops, and
//! every chain), turns each user action into one write, and builds [`LoopsView`]: the slots
//! header, the active loops and chains as a lineage tree, a collapsed Recent section, and every
//! chain's editor ([`ChainPanelView`], what the single loop queue panel was).
//!
//! Every action a drag could do in a chain has a plain path: `Add` and `Move { before }` are what
//! a drop sends, `MoveUp`, `MoveDown`, `Remove` and the row menu's `Add` are the buttons and keys.
//!
//! It follows the daemon live: a loop or chain changing (any client's write) reloads it, and while
//! anything works a task or a run changing reloads it too, so task positions stay fresh (a run
//! settling emits no loop event of its own).

use std::collections::{HashMap, HashSet};

use ot_client::domain::{
    AgentStatus, AgentsOff, ChainEntryState, ChainId, ChainState, DriverCapabilities, LoopId,
    LoopOrigin, LoopState, MAX_CHILDREN_PER_LOOP, MAX_LOOP_DEPTH, MAX_LOOP_SLOTS, OnFailure, Patch,
    PlanId, RepositoryId,
};
use ot_client::{
    ChainDetail, ChainItem, ChainSettingsPatch, LoopItem, LoopSettingsPatch, LoopsOverview,
};

use crate::agents::{self, DriverChoiceView};
use crate::catalog::Catalog;
use crate::chat_ref::CopyActionView;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::composer::ChoiceView;
use crate::effect::Effect;
use crate::plans::{PlanRowView, PlansView};
use crate::projects::ProjectKeyHintView;
use crate::remote::pull_request_url;
use crate::run_config;
use crate::toasts::Toast;

mod filters;
mod queue;
mod stacks;

pub use filters::{LoopsFilterView, LoopsScopeGroupView, StackFilterState, StackStatView};
pub use queue::PlanSelectionView;
pub(crate) use stacks::StackKey;
pub use stacks::{
    StackAction, StackActionView, StackAddSlotView, StackCountsView, StackGroup, StackGroupView,
    StackNodeKind, StackNodeState, StackNodeView, StackPanelView, StackRestart, StackRowView,
    StackTreeItemView, StackTreeRowView,
};

// ----- inputs -----

/// What the Loops view's controls send. Every id is the string a view carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoopsInput {
    /// Start a plan's loop with the plan's own settings (a plan row's Start loop).
    StartLoop {
        plan_id: String,
    },
    /// Turn the plans lists' multi-select mode on or off; off forgets what was ticked.
    SelectPlans {
        on: bool,
    },
    /// Tick or untick a plan (the title is for the summary's refusals).
    TogglePlanSelected {
        plan_id: String,
        title: String,
    },
    /// Start a loop for every ticked plan, in the order ticked (`loop.startMany`).
    QueueSelected,
    /// Start a paused (proposed), failed or stopped loop again.
    ResumeLoop {
        loop_id: String,
    },
    /// Ask to stop a loop; nothing stops until `ConfirmStop`.
    RequestStopLoop {
        loop_id: String,
    },
    /// Ask to stop a chain now; nothing stops until `ConfirmStop`.
    RequestStopChain {
        chain_id: String,
    },
    CancelStop,
    /// Stop what was asked about; for a loop, `stop_children` stops what it delegated too.
    ConfirmStop {
        stop_children: bool,
    },
    /// Delete a loop that is not active; its attempts stay, its children are unlinked.
    DeleteLoop {
        loop_id: String,
    },
    /// Whether the loops and chains a loop delegates start at once, or land paused.
    SetAutoStartChildren {
        loop_id: String,
        on: bool,
    },
    /// Propose a loop of `plan_id` under loop `parent_loop_id`.
    DelegatePlan {
        parent_loop_id: String,
        plan_id: String,
    },
    /// Propose a chain of plans under loop `parent_loop_id`.
    DelegateChain {
        parent_loop_id: String,
        name: String,
        plan_ids: Vec<String>,
    },
    /// Make a chain of plans, not started.
    CreateChain {
        name: String,
        plan_ids: Vec<String>,
    },
    /// Delete a chain with no plan running; its loops stay.
    DeleteChain {
        chain_id: String,
    },
    /// One chain's editor.
    Chain {
        chain_id: String,
        input: ChainInput,
    },
    /// Open or close the Recent section.
    ToggleRecent,
    /// How many loops may run at once (`loops.maxConcurrent`, 1 to [`MAX_LOOP_SLOTS`]).
    SetMaxConcurrent {
        slots: u32,
    },
    /// Show only the stacks whose name, or a plan of theirs, has `text` (empty: all).
    SetFilterText {
        text: String,
    },
    /// Show only the stacks in `state` (`None`: any).
    SetFilterState {
        state: Option<StackFilterState>,
    },
    /// Show only one project's or repository's stacks: a [`LoopsFilterView::scopes`] choice's id.
    SetFilterScope {
        id: String,
    },
    ClearFilters,
    /// Open a stack's detail route (a row's id, `chain:<id>` or `loop:<id>`).
    SelectStack {
        stack_id: String,
    },
    /// Leave the detail route for the screen it was opened from.
    CloseStack,
    /// K and J on the detail route: show the stack `delta` rows away in the list instead.
    StepStack {
        delta: i32,
    },
    /// A card's "+" (`parent_plan_id`: that plan) or the slot off `main` (`None`): show the plan
    /// picker there.
    OpenAddSlot {
        stack_id: String,
        parent_plan_id: Option<String>,
    },
    CloseAddSlot,
    /// An action button of a stack's detail route.
    StackAction {
        stack_id: String,
        action: StackAction,
    },
}

/// What one chain's editor sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChainInput {
    /// Append a plan (a row's menu, or a plan row dropped on the chain).
    Add {
        plan_id: String,
    },
    /// A plan row dropped on a queued card: join just before that card.
    AddBefore {
        plan_id: String,
        before: String,
    },
    /// Take a queued plan out.
    Remove {
        plan_id: String,
    },
    /// Move a queued card one place earlier or later among the queued ones.
    MoveUp {
        plan_id: String,
    },
    MoveDown {
        plan_id: String,
    },
    /// A card dropped before another (`None`: at the end of the queued ones).
    Move {
        plan_id: String,
        before: Option<String>,
    },
    SetStack {
        stack: bool,
    },
    /// On failure: skip the plan and go on (`true`), or stop the chain (`false`).
    SetSkipOnFailure {
        skip: bool,
    },
    /// Keep the order shown (`true`), or start the longest plans first (`false`).
    SetKeepOrder {
        keep: bool,
    },
    /// The agent its loops use; empty is automatic. The model and effort follow it.
    SetDriver {
        driver: String,
    },
    SetModel {
        model: Option<String>,
    },
    SetEffort {
        effort: Option<String>,
    },
    /// Start the chain, or resume it when paused or stopped, or cancel a pending pause.
    Start,
    /// Pause after the plan in hand.
    Pause,
    /// Queue a failed or skipped plan again.
    Retry {
        plan_id: String,
    },
    /// Remove the done, failed and skipped entries.
    ClearFinished,
    /// Plans picked in an add slot: stacked on `parent_plan_id`, or starting from `main` with
    /// none, after that parent's children, in the order given. Closes the slot.
    AddUnder {
        plan_ids: Vec<String>,
        parent_plan_id: Option<String>,
    },
    /// A queued card dropped on another card (`parent_plan_id`), or on the slot off `main`
    /// (`None`): it re-parents, with the plans stacked on it.
    SetParent {
        plan_id: String,
        parent_plan_id: Option<String>,
    },
}

/// One write to one chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChainWrite {
    Add(Vec<PlanId>),
    /// Plans stacked on a plan (`None`: starting from `main`).
    AddUnder(Vec<PlanId>, Option<PlanId>),
    /// A queued entry moved under another parent (`None`: `main`).
    SetParent(PlanId, Option<PlanId>),
    Remove(PlanId),
    /// Every queued entry, exactly once, in the new order.
    Reorder(Vec<PlanId>),
    Retry(PlanId),
    ClearFinished,
    Settings(ChainSettingsPatch),
    Start,
    Pause,
    Stop,
}

/// One write to the daemon's loops and chains.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoopsWrite {
    StartLoop(PlanId),
    /// Start a loop for each plan, in this order, with the title each is named by in the summary.
    QueueMany(Vec<(PlanId, String)>),
    ResumeLoop(LoopId),
    /// Start a stack's failed and stopped loops again.
    Restart(StackRestart),
    StopLoop {
        id: LoopId,
        stop_children: bool,
    },
    DeleteLoop(LoopId),
    LoopSettings(LoopId, LoopSettingsPatch),
    DelegatePlan {
        parent: LoopId,
        plan_id: PlanId,
    },
    DelegateChain {
        parent: LoopId,
        name: String,
        plan_ids: Vec<PlanId>,
    },
    CreateChain {
        name: String,
        plan_ids: Vec<PlanId>,
    },
    DeleteChain(ChainId),
    Chain(ChainId, ChainWrite),
    /// The global slot cap.
    MaxConcurrent(u32),
}

impl LoopsWrite {
    /// The toast's title when the write is refused.
    const fn failure_title(&self) -> &'static str {
        match self {
            Self::StartLoop(_) => "Could not start the loop",
            Self::QueueMany(_) => "Could not queue the plans",
            Self::ResumeLoop(_) => "Could not start the loop again",
            Self::Restart(_) => "Could not restart every loop",
            Self::StopLoop { .. } => "Could not stop the loop",
            Self::DeleteLoop(_) => "Could not delete the loop",
            Self::LoopSettings(..) => "Could not change the loop's settings",
            Self::DelegatePlan { .. } => "Could not delegate the plan",
            Self::DelegateChain { .. } => "Could not delegate the chain",
            Self::CreateChain { .. } => "Could not create the chain",
            Self::DeleteChain(_) => "Could not delete the chain",
            Self::MaxConcurrent(_) => "Could not change how many loops run at once",
            Self::Chain(_, write) => match write {
                ChainWrite::Add(_) | ChainWrite::AddUnder(..) => "Could not add to the stack",
                ChainWrite::SetParent(..) => "Could not move the plan",
                ChainWrite::Remove(_) => "Could not remove from the chain",
                ChainWrite::Reorder(_) => "Could not reorder the chain",
                ChainWrite::Retry(_) => "Could not queue the plan again",
                ChainWrite::ClearFinished => "Could not clear the finished plans",
                ChainWrite::Settings(_) => "Could not change the chain's settings",
                ChainWrite::Start => "Could not start the chain",
                ChainWrite::Pause => "Could not pause the chain",
                ChainWrite::Stop => "Could not stop the chain",
            },
        }
    }
}

/// What can happen to the Loops view. Its events are short-lived: one at a time, not stored.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Read everything again (reads that overlap fold into one follow-up).
    Refresh,
    Loaded {
        generation: u64,
        overview: LoopsOverview,
    },
    LoadFailed {
        generation: u64,
    },
    Input(LoopsInput),
    /// `loop.startMany` answered: one summary of what started, waits and was refused.
    Queued {
        plans: Vec<(PlanId, String)>,
        outcomes: Vec<ot_client::LoopStartOutcome>,
    },
    /// A write answered: a chain write with the whole chain, any other with `None`.
    Written {
        write: LoopsWrite,
        outcome: Result<Option<ChainDetail>, ClientFailure>,
    },
    /// A task or a plan's runs changed: reload while anything works.
    RunMoved,
}

// ----- the view -----

/// Where a loop is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopStateView {
    /// Held: a proposed child, or a loop held back.
    Paused,
    Waiting,
    Running,
    Done,
    Failed,
    Stopped,
}

/// A button: its label and whether it works now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopActionView {
    pub label: String,
    pub enabled: bool,
    /// Why it is off.
    pub reason: Option<String>,
}

impl LoopActionView {
    fn new(label: &str, reason: Option<String>) -> Self {
        Self {
            label: label.to_owned(),
            enabled: reason.is_none(),
            reason,
        }
    }
}

/// One loop, as a row of the tree or of Recent.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopRowView {
    pub loop_id: String,
    pub plan_id: String,
    pub title: String,
    pub state: LoopStateView,
    /// "Running · task 2 of 5", "Waiting for a slot · 1st in line", "Proposed", "Done · 5 of 5
    /// tasks", "Failed", "Stopped".
    pub status: String,
    pub tone: Tone,
    /// The running loop's bar, 0.0 to 1.0.
    pub progress: Option<f32>,
    /// "Delegated by an agent" for an agent's loop.
    pub origin_label: Option<String>,
    /// "Claude Code · Opus · medium", or "Default agent".
    pub settings_label: String,
    /// Why its latest attempt failed or why it stopped.
    pub failure: Option<String>,
    /// Its latest attempt, to open ("View run").
    pub run_id: Option<String>,
    pub attempts: u32,
    /// "Attempt 3" once it has tried more than once.
    pub attempts_label: Option<String>,
    /// The chain that started it.
    pub chain_name: Option<String>,
    pub auto_start_children: bool,
    /// Its children the view knows of (loops and chains, a chain counting once).
    pub children: u32,
    pub stop: LoopActionView,
    /// "Start" (proposed or paused), "Retry" (failed) or "Start again" (stopped); `None` when it
    /// cannot start from where it is.
    pub resume: Option<LoopActionView>,
    pub can_delete: bool,
    /// Delegate a plan or a chain under it.
    pub delegate: LoopActionView,
}

impl LoopRowView {
    /// What its menu copies: the loop's id.
    #[must_use]
    pub fn copy_actions(&self) -> Vec<CopyActionView> {
        vec![stacks::copy_id(&self.loop_id, "loop id")]
    }
}

/// One chain, as a node of the tree. Its editor is the [`ChainPanelView`] with the same id.
#[derive(Clone, Debug, PartialEq)]
pub struct ChainRowView {
    pub chain_id: String,
    pub name: String,
    pub phase: ChainPhase,
    /// "Running", "Pausing", "Paused", "Stopped"; none before it starts.
    pub status_label: Option<String>,
    pub tone: Tone,
    /// "3 plans · 14 tasks", or "Plan 2 of 3 · 6 of 14 tasks done".
    pub summary: String,
    /// "Delegated by an agent" for an agent's chain.
    pub origin_label: Option<String>,
}

/// One node of the lineage tree, in drawing order: a parent comes before its children, which sit
/// one `depth` deeper. A view type crosses to Swift as it is, so the row is not boxed.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum LoopNodeView {
    Loop { depth: u32, row: LoopRowView },
    Chain { depth: u32, chain: ChainRowView },
}

/// The stop confirmation, for a loop or a chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopStopConfirmView {
    pub heading: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
    /// "Also stop 2 children", when a loop has children that would keep going.
    pub also_stop_children_label: Option<String>,
}

/// Where a chain is, for the pill and which controls show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainPhase {
    /// Not started (idle, or nothing loaded): the panel builds the chain.
    Building,
    Running,
    /// Finishing the plan in hand, then pausing.
    Pausing,
    Paused,
    Stopped,
}

/// Where one card is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainCardState {
    Queued,
    Running,
    Done,
    Failed,
    Skipped,
}

/// One plan's share of a chain's progress bar: as wide as its tasks.
#[derive(Clone, Debug, PartialEq)]
pub struct ChainSegmentView {
    pub plan_id: String,
    /// Its task count (at least 1): the segment's relative width.
    pub weight: u32,
    /// 0.0 to 1.0 of the segment filled.
    pub progress: f32,
    pub state: ChainCardState,
    /// For the bar's accessible label: "Plan 2: 1 of 5 tasks done".
    pub label: String,
}

/// One plan in a chain.
#[derive(Clone, Debug, PartialEq)]
pub struct ChainCardView {
    pub plan_id: String,
    /// 1-based, as the "stacks on N" notes number them.
    pub number: u32,
    pub title: String,
    pub state: ChainCardState,
    /// "feature · 4 tasks" while queued; "Done · 5 of 5 tasks", "Running · task 2 of 5",
    /// "Failed", "Skipped" after.
    pub status: String,
    pub tone: Tone,
    /// "from main", "stacks on 2" (queued: "will stack on 2"), "stacked on 1".
    pub stack_note: String,
    /// The running card's bar, 0.0 to 1.0.
    pub progress: Option<f32>,
    /// Why it failed or was skipped.
    pub failure: Option<String>,
    /// "Draft PR #12" once the entry's run opened one, and its link: the address
    /// the forge gave, else one built from the repository's remote. With neither (an unknown
    /// host): draw the label as plain text.
    pub pr_label: Option<String>,
    pub pr_url: Option<String>,
    /// The run to open ("View run"), once there is one.
    pub run_id: Option<String>,
    /// Queued: it can be dragged, moved and removed.
    pub reorderable: bool,
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub can_remove: bool,
    pub can_retry: bool,
}

/// A chain's settings: switchable while it is not working, a summary while it is.
#[derive(Clone, Debug, PartialEq)]
pub struct ChainSettingsView {
    pub stack: bool,
    pub skip_on_failure: bool,
    /// Plans start in the order shown, not longest first.
    pub keep_order: bool,
    /// "Automatic" (empty id), then each driver.
    pub drivers: Vec<DriverChoiceView>,
    /// "Automatic", then the chosen driver's models; only "Automatic" with no driver chosen.
    pub models: Vec<ChoiceView>,
    pub efforts: Vec<ChoiceView>,
    pub editable: bool,
    /// Why they cannot be changed now.
    pub disabled_reason: Option<String>,
    /// The read-only lines for a working chain: "Stacking on · stops if a plan fails",
    /// "Claude Code · Opus · medium".
    pub summary: Vec<String>,
}

/// One chain's editor, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ChainPanelView {
    pub chain_id: String,
    pub name: String,
    pub phase: ChainPhase,
    /// The pill: "Running", "Pausing", "Paused", "Stopped"; none before it starts.
    pub status_label: Option<String>,
    pub tone: Tone,
    /// Before start: "3 plans · 14 tasks". After: "Plan 2 of 3 · 6 of 14 tasks done".
    pub summary: String,
    /// "Delegated by an agent" for an agent's chain.
    pub origin_label: Option<String>,
    pub plan_count: u32,
    pub task_count: u32,
    pub tasks_done: u32,
    pub segments: Vec<ChainSegmentView>,
    /// The column's root: "main".
    pub base_label: String,
    pub cards: Vec<ChainCardView>,
    /// The add target's text (it opens the plan picker, and takes a dragged card).
    pub drop_label: String,
    /// Shown inside the drop target when the chain is empty.
    pub empty_hint: Option<String>,
    pub settings: ChainSettingsView,
    pub start: LoopActionView,
    pub pause: LoopActionView,
    pub stop: LoopActionView,
    pub can_clear_finished: bool,
    /// It has no plan running, so it can be deleted.
    pub can_delete: bool,
    /// Plans can be added now (the daemon is reachable).
    pub can_add: bool,
}

/// A plan a loop or chain can be made of: nothing holds it and it has work left. The Loops
/// view's delegate and new-chain pickers offer these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopPlanChoiceView {
    pub plan_id: String,
    pub title: String,
    /// "feature · 4 tasks".
    pub meta: String,
}

/// The Loops view, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopsView {
    pub loaded: bool,
    /// Loops running now, and how many may.
    pub slots_used: u32,
    pub slots_total: u32,
    /// "2 of 3 slots".
    pub slots_label: String,
    /// The most the slot cap may be set to (its least is 1).
    pub slots_max: u32,
    /// "1 waiting for a slot", while any loop waits.
    pub waiting_label: Option<String>,
    /// The active and paused loops and the chains at work, as a lineage tree.
    pub tree: Vec<LoopNodeView>,
    /// Shown when the tree is empty.
    pub empty_hint: Option<String>,
    /// The latest finished loops, the most recent first.
    pub recent: Vec<LoopRowView>,
    /// The Recent section is open (it starts closed).
    pub recent_open: bool,
    /// "Recent · 4".
    pub recent_label: String,
    /// Every chain's editor, oldest first: the ones at work and the ones being built.
    pub chains: Vec<ChainPanelView>,
    pub confirm_stop: Option<LoopStopConfirmView>,
    /// The keep-awake line, while anything works.
    pub keep_awake: Option<String>,
    /// A write is on its way.
    pub busy: bool,
    /// Loops and chains can be started and made now (the daemon is reachable and the view
    /// loaded).
    pub can_create: bool,
    /// The plans a delegate or a new chain may name; the app fills it from the plans it holds.
    pub plan_choices: Vec<LoopPlanChoiceView>,
    /// The main list: one row per stack, grouped by what the user must do (plan 01a25910).
    pub groups: Vec<StackGroupView>,
    /// The list's sidebar: how many stacks are in each state, and the filters on `groups`.
    pub filters: LoopsFilterView,
    /// Shown when there are no stacks at all (filtered out is [`LoopsFilterView::no_match`]).
    pub stacks_empty_hint: Option<String>,
    /// The stack last opened: what the detail route shows. `None` while the loops load, and once
    /// the stack is gone.
    pub panel: Option<StackPanelView>,
    /// The list's keys; the detail route's are the panel's.
    pub key_hints: Vec<ProjectKeyHintView>,
}

impl LoopsView {
    /// The loop of `plan_id` the view knows of: its active or paused one, else its latest
    /// finished one.
    #[must_use]
    pub fn loop_of(&self, plan_id: &str) -> Option<&LoopRowView> {
        self.tree
            .iter()
            .find_map(|node| match node {
                LoopNodeView::Loop { row, .. } if row.plan_id == plan_id => Some(row),
                _ => None,
            })
            .or_else(|| self.recent.iter().find(|row| row.plan_id == plan_id))
    }
}

impl Default for LoopsView {
    fn default() -> Self {
        LoopsModel::default().view()
    }
}

// ----- pure logic -----

/// A chain's queued entries' plans, in chain order.
#[must_use]
pub fn queued_ids(chain: &ChainDetail) -> Vec<PlanId> {
    chain
        .entries
        .iter()
        .filter(|item| item.entry.state == ChainEntryState::Queued)
        .map(|item| item.entry.plan_id)
        .collect()
}

/// `queued` with `id` moved `delta` places (negative: earlier); `None` when it is not there or
/// would not move.
#[must_use]
pub fn move_by(queued: &[PlanId], id: PlanId, delta: isize) -> Option<Vec<PlanId>> {
    let from = queued.iter().position(|p| *p == id)?;
    let to = from.checked_add_signed(delta)?;
    if to >= queued.len() || to == from {
        return None;
    }
    let mut next = queued.to_vec();
    let moved = next.remove(from);
    next.insert(to, moved);
    Some(next)
}

/// `queued` with `id` placed just before `before` (`None`: last); `None` when nothing changes,
/// when `id` is not queued, or when `before` is not.
#[must_use]
pub fn move_before(queued: &[PlanId], id: PlanId, before: Option<PlanId>) -> Option<Vec<PlanId>> {
    if before == Some(id) || !queued.contains(&id) {
        return None;
    }
    let mut next: Vec<PlanId> = queued.iter().copied().filter(|p| *p != id).collect();
    let at = match before {
        Some(before) => next.iter().position(|p| *p == before)?,
        None => next.len(),
    };
    next.insert(at, id);
    (next != queued).then_some(next)
}

/// Whether a chain has something at work or waiting: it runs, pauses or is paused, or an entry is
/// queued, running or failed (each holds its plan).
fn chain_in_play(chain: &ChainDetail) -> bool {
    matches!(
        chain.chain.state,
        ChainState::Running | ChainState::Pausing | ChainState::Paused
    ) || chain.entries.iter().any(|i| i.entry.state.holds_plan())
}

fn number_of(chain: &ChainDetail, plan_id: PlanId) -> Option<u32> {
    chain
        .entries
        .iter()
        .position(|item| item.entry.plan_id == plan_id)
        .map(|i| i as u32 + 1)
}

fn plural(n: u32, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub(crate) fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (1, 11) | (2, 12) | (3, 13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

fn card_state(state: ChainEntryState) -> ChainCardState {
    match state {
        ChainEntryState::Queued => ChainCardState::Queued,
        ChainEntryState::Running => ChainCardState::Running,
        ChainEntryState::Done => ChainCardState::Done,
        ChainEntryState::Failed => ChainCardState::Failed,
        ChainEntryState::Skipped => ChainCardState::Skipped,
    }
}

const fn loop_state(state: LoopState) -> LoopStateView {
    match state {
        LoopState::Paused => LoopStateView::Paused,
        LoopState::Waiting => LoopStateView::Waiting,
        LoopState::Running => LoopStateView::Running,
        LoopState::Done => LoopStateView::Done,
        LoopState::Failed => LoopStateView::Failed,
        LoopState::Stopped => LoopStateView::Stopped,
    }
}

/// The task being worked on (1-based) among `total`.
fn task_position(done: u32, total: u32) -> u32 {
    (done + 1).min(total.max(1))
}

fn fraction(done: u32, total: u32) -> f32 {
    if total == 0 {
        0.0
    } else {
        (done as f32 / total as f32).clamp(0.0, 1.0)
    }
}

fn origin_label(origin: LoopOrigin) -> Option<String> {
    (origin == LoopOrigin::Agent).then(|| "Delegated by an agent".to_owned())
}

fn stack_note(chain: &ChainDetail, item: &ChainItem) -> String {
    let queued = item.entry.state == ChainEntryState::Queued;
    match item.stacks_on {
        None => "from main".to_owned(),
        Some(base) => match number_of(chain, base) {
            Some(n) if queued => format!("stacks on {n}"),
            Some(n) => format!("stacked on {n}"),
            None => "stacked on a finished plan".to_owned(),
        },
    }
}

fn card(
    chain: &ChainDetail,
    index: usize,
    queued: &[PlanId],
    pr_url: Option<String>,
) -> ChainCardView {
    let item = &chain.entries[index];
    let state = card_state(item.entry.state);
    let plan_id = item.entry.plan_id;
    let tasks = plural(item.tasks_total, "task", "tasks");
    let (status, tone) = match state {
        ChainCardState::Queued => (format!("{} · {tasks}", item.category), Tone::Neutral),
        ChainCardState::Running => (
            format!(
                "Running · task {} of {}",
                task_position(item.tasks_done, item.tasks_total),
                item.tasks_total.max(1)
            ),
            Tone::Active,
        ),
        ChainCardState::Done => (
            format!("Done · {} of {} tasks", item.tasks_done, item.tasks_total),
            Tone::Success,
        ),
        ChainCardState::Failed => ("Failed".to_owned(), Tone::Danger),
        ChainCardState::Skipped => ("Skipped".to_owned(), Tone::Warning),
    };
    let at = queued.iter().position(|p| *p == plan_id);
    let is_queued = state == ChainCardState::Queued;
    ChainCardView {
        plan_id: plan_id.to_string(),
        number: index as u32 + 1,
        title: item.title.clone(),
        state,
        status,
        tone,
        stack_note: stack_note(chain, item),
        progress: (state == ChainCardState::Running)
            .then(|| fraction(item.tasks_done, item.tasks_total)),
        failure: item.entry.failure_reason.clone(),
        pr_label: match (item.entry.pr_number, &item.entry.pr_url) {
            (Some(n), _) => Some(format!("Draft PR #{n}")),
            (None, Some(_)) => Some("Draft PR".to_owned()),
            (None, None) => None,
        },
        pr_url,
        run_id: item.entry.run_id.map(|id| id.to_string()),
        reorderable: is_queued,
        can_move_up: is_queued && at.is_some_and(|i| i > 0),
        can_move_down: is_queued && at.is_some_and(|i| i + 1 < queued.len()),
        can_remove: is_queued,
        can_retry: matches!(state, ChainCardState::Failed | ChainCardState::Skipped),
    }
}

fn phase(state: ChainState) -> ChainPhase {
    match state {
        ChainState::Idle => ChainPhase::Building,
        ChainState::Running => ChainPhase::Running,
        ChainState::Pausing => ChainPhase::Pausing,
        ChainState::Paused => ChainPhase::Paused,
        ChainState::Stopped => ChainPhase::Stopped,
    }
}

fn phase_pill(phase: ChainPhase) -> (Option<String>, Tone) {
    let (label, tone) = match phase {
        ChainPhase::Building => (None, Tone::Neutral),
        ChainPhase::Running => (Some("Running"), Tone::Active),
        ChainPhase::Pausing => (Some("Pausing"), Tone::Warning),
        ChainPhase::Paused => (Some("Paused"), Tone::Warning),
        ChainPhase::Stopped => (Some("Stopped"), Tone::Danger),
    };
    (label.map(str::to_owned), tone)
}

/// "3 plans · 14 tasks" before a chain starts, "Plan 2 of 3 · 6 of 14 tasks done" after.
fn chain_summary(chain: &ChainDetail) -> String {
    let plan_count = chain.entries.len() as u32;
    let task_count: u32 = chain.entries.iter().map(|i| i.tasks_total).sum();
    let tasks_done: u32 = chain.entries.iter().map(|i| i.tasks_done).sum();
    let phase = phase(chain.chain.state);
    let current = chain
        .running()
        .and_then(|r| number_of(chain, r.entry.plan_id))
        .or_else(|| {
            chain
                .next_queued()
                .and_then(|n| number_of(chain, n.entry.plan_id))
        });
    if phase == ChainPhase::Building || current.is_none() && phase != ChainPhase::Stopped {
        format!(
            "{} · {}",
            plural(plan_count, "plan", "plans"),
            plural(task_count, "task", "tasks")
        )
    } else {
        format!(
            "Plan {} of {plan_count} · {tasks_done} of {task_count} tasks done",
            current.unwrap_or(plan_count)
        )
    }
}

fn id<T: std::str::FromStr>(text: &str) -> Option<T> {
    text.parse().ok()
}

// ----- the model -----

/// What a stop confirmation is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopTarget {
    Loop(LoopId),
    Chain(ChainId),
}

/// The Loops view's model: the daemon's last answer plus the few things the view itself holds.
#[derive(Debug, Default)]
pub struct LoopsModel {
    overview: Option<LoopsOverview>,
    generation: u64,
    loading: bool,
    /// Something changed while a read was in flight: read again when it lands.
    dirty: bool,
    online: bool,
    /// Writes sent and not yet answered.
    writing: u32,
    confirming: Option<StopTarget>,
    /// A plan added to a chain by a drop on a card, and the card it goes before once the add
    /// lands.
    placing: Option<(ChainId, PlanId, PlanId)>,
    recent_open: bool,
    /// The stack last opened on the detail route; the list marks its row.
    open_stack: Option<stacks::StackKey>,
    /// The add slot "+" opened.
    add_slot: Option<stacks::AddSlot>,
    agents: Vec<AgentStatus>,
    /// The agents switched off, and where.
    agents_off: AgentsOff,
    capabilities: Vec<DriverCapabilities>,
    agents_loaded: bool,
    /// Each repository's remote, to build the address of a pull request that came without one.
    remotes: HashMap<RepositoryId, String>,
    /// The list's filters, kept while the app runs.
    filter: filters::StackFilter,
    /// What the project and repository filter offers.
    scopes: filters::Scopes,
    /// The plans lists' multi-select mode and what is ticked in it.
    selection: queue::Selection,
}

impl LoopsModel {
    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.dirty = false;
            self.writing = 0;
            self.placing = None;
        }
    }

    pub(crate) fn set_agent_setup(
        &mut self,
        agents: &[AgentStatus],
        capabilities: &[DriverCapabilities],
    ) {
        self.agents = agents.to_vec();
        self.capabilities = capabilities.to_vec();
        self.agents_loaded = true;
    }

    pub(crate) fn set_agents_off(&mut self, off: &AgentsOff) {
        self.agents_off = off.clone();
    }

    /// The repositories a chain's plans work in: its agent has to be on in each.
    fn chain_repositories(chain: &ChainDetail) -> Vec<RepositoryId> {
        let entries = chain.entries.iter();
        entries.filter_map(|item| item.repository_id).collect()
    }

    pub(crate) fn set_catalog(&mut self, catalog: &Catalog) {
        self.remotes = catalog
            .repositories()
            .iter()
            .filter_map(|r| Some((r.id, r.remote_url.clone()?)))
            .collect();
        self.set_scopes(catalog);
    }

    /// An entry's pull request page: the address the run kept, else the one its repository's
    /// remote gives. A run settled over the API (an agent's, or "Mark recovered") names only the
    /// number.
    fn pr_url(&self, item: &ChainItem) -> Option<String> {
        if let Some(url) = &item.entry.pr_url {
            return Some(url.clone());
        }
        let remote = self.remotes.get(&item.repository_id?)?;
        pull_request_url(remote, item.entry.pr_number?)
    }

    pub(crate) const fn agents_loaded(&self) -> bool {
        self.agents_loaded
    }

    /// How many loops are active (running or waiting for a slot), for the sidebar's count.
    pub(crate) fn active_count(&self) -> Option<u32> {
        self.overview
            .as_ref()
            .map(|o| u32::try_from(o.active.len()).unwrap_or(u32::MAX))
    }

    /// Plan rows as the delegate and new-chain pickers offer them: the ones a loop can start
    /// for (call after [`Self::decorate`]).
    pub(crate) fn plan_choices(rows: &[PlanRowView]) -> Vec<LoopPlanChoiceView> {
        rows.iter()
            .filter(|row| row.can_start_loop)
            .map(|row| LoopPlanChoiceView {
                plan_id: row.id.clone(),
                title: row.title.clone(),
                meta: row.meta.clone(),
            })
            .collect()
    }

    /// The overview as last read.
    #[must_use]
    pub const fn overview(&self) -> Option<&LoopsOverview> {
        self.overview.as_ref()
    }

    fn chain(&self, id: ChainId) -> Option<&ChainDetail> {
        self.overview
            .as_ref()?
            .chains
            .iter()
            .find(|c| c.chain.id == id)
    }

    /// Every loop the view knows of: active, paused and recent.
    fn loops(&self) -> impl Iterator<Item = &LoopItem> {
        self.overview
            .iter()
            .flat_map(|o| o.active.iter().chain(&o.paused).chain(&o.recent))
    }

    fn find_loop(&self, id: LoopId) -> Option<&LoopItem> {
        self.loops().find(|item| item.looped.id == id)
    }

    /// Anything works: a loop is active or a chain runs.
    fn working(&self) -> bool {
        self.overview.as_ref().is_some_and(|o| {
            !o.active.is_empty() || o.chains.iter().any(|c| c.chain.state.is_active())
        })
    }

    fn request(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        if self.loading {
            self.dirty = true;
            return Vec::new();
        }
        self.loading = true;
        self.generation += 1;
        vec![Effect::LoadLoops {
            generation: self.generation,
        }]
    }

    fn write(&mut self, write: LoopsWrite) -> Vec<Effect> {
        if !self.online || self.overview.is_none() {
            return Vec::new();
        }
        self.writing += 1;
        vec![Effect::WriteLoops { write }]
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Refresh => self.request(),
            Event::RunMoved => {
                if self.working() {
                    self.request()
                } else {
                    Vec::new()
                }
            }
            Event::Loaded {
                generation,
                overview,
            } => {
                if generation != self.generation {
                    return Vec::new();
                }
                self.loading = false;
                self.set_overview(overview);
                if std::mem::take(&mut self.dirty) {
                    return self.request();
                }
                Vec::new()
            }
            Event::LoadFailed { generation } => {
                if generation == self.generation {
                    self.loading = false;
                    self.dirty = false;
                }
                Vec::new()
            }
            Event::Queued { plans, outcomes } => queue::summary(&plans, &outcomes)
                .map(Effect::Toast)
                .into_iter()
                .collect(),
            Event::Written { write, outcome } => self.written(&write, outcome),
            Event::Input(input) => self.input(input),
        }
    }

    fn written(
        &mut self,
        write: &LoopsWrite,
        outcome: Result<Option<ChainDetail>, ClientFailure>,
    ) -> Vec<Effect> {
        self.writing = self.writing.saturating_sub(1);
        let placing = match write {
            LoopsWrite::Chain(chain_id, ChainWrite::Add(added)) => self
                .placing
                .take()
                .filter(|(at, id, _)| at == chain_id && added == &[*id]),
            _ => None,
        };
        match outcome {
            Ok(chain) => {
                let mut effects = Vec::new();
                if let Some(chain) = chain {
                    // A plan dropped on a card joined at the end: now put it before that card
                    // (it stays last when that card has started or left meanwhile).
                    let next = placing.and_then(|(_, id, before)| {
                        move_before(&queued_ids(&chain), id, Some(before))
                    });
                    let chain_id = chain.chain.id;
                    self.put_chain(chain);
                    if let Some(ids) = next {
                        effects.extend(
                            self.write(LoopsWrite::Chain(chain_id, ChainWrite::Reorder(ids))),
                        );
                    }
                }
                // Loops move with any write (a chain's entries are loops): read the whole again.
                effects.extend(self.request());
                effects
            }
            Err(failure) => {
                // Things may have moved under us (another client): read them again.
                let mut effects = Toast::action_failed(write.failure_title(), &failure);
                effects.extend(self.request());
                effects
            }
        }
    }

    /// Put a chain's fresh answer in place of the one held.
    fn put_chain(&mut self, chain: ChainDetail) {
        let Some(overview) = &mut self.overview else {
            return;
        };
        match overview
            .chains
            .iter_mut()
            .find(|c| c.chain.id == chain.chain.id)
        {
            Some(held) => *held = chain,
            None => overview.chains.push(chain),
        }
        self.settle_confirm();
    }

    fn set_overview(&mut self, overview: LoopsOverview) {
        self.overview = Some(overview);
        self.settle_confirm();
    }

    /// Forget a stop confirmation once there is nothing left to stop.
    fn settle_confirm(&mut self) {
        let stoppable = match self.confirming {
            None => return,
            Some(StopTarget::Loop(id)) => self.loop_stop_block(id).is_none(),
            Some(StopTarget::Chain(id)) => self.chain(id).is_some_and(|c| {
                matches!(
                    c.chain.state,
                    ChainState::Running | ChainState::Pausing | ChainState::Paused
                )
            }),
        };
        if !stoppable {
            self.confirming = None;
        }
    }

    fn input(&mut self, input: LoopsInput) -> Vec<Effect> {
        if self.overview.is_none() {
            return Vec::new();
        }
        match input {
            LoopsInput::StartLoop { plan_id } => match id::<PlanId>(&plan_id) {
                Some(plan) if self.plan_holder(plan).is_none() => {
                    self.write(LoopsWrite::StartLoop(plan))
                }
                _ => Vec::new(),
            },
            LoopsInput::SelectPlans { on } => {
                self.selection.clear();
                self.selection.selecting = on;
                Vec::new()
            }
            LoopsInput::TogglePlanSelected { plan_id, title } => {
                if let Some(plan) = id::<PlanId>(&plan_id)
                    && self.selection.selecting
                    && (self.selection.contains(plan) || self.plan_holder(plan).is_none())
                {
                    self.selection.toggle(plan, title);
                }
                Vec::new()
            }
            LoopsInput::QueueSelected => {
                if !self.selection.selecting || self.selection.picked.is_empty() {
                    return Vec::new();
                }
                let plans = std::mem::take(&mut self.selection.picked);
                self.selection.clear();
                self.write(LoopsWrite::QueueMany(plans))
            }
            LoopsInput::ResumeLoop { loop_id } => match id::<LoopId>(&loop_id)
                .and_then(|id| self.find_loop(id))
                .and_then(|item| self.resume_action(item).filter(|a| a.enabled).map(|_| item))
            {
                Some(item) => {
                    let id = item.looped.id;
                    self.write(LoopsWrite::ResumeLoop(id))
                }
                None => Vec::new(),
            },
            LoopsInput::RequestStopLoop { loop_id } => {
                if let Some(id) = id::<LoopId>(&loop_id)
                    && self.loop_stop_block(id).is_none()
                {
                    self.confirming = Some(StopTarget::Loop(id));
                }
                Vec::new()
            }
            LoopsInput::RequestStopChain { chain_id } => {
                if let Some(id) = id::<ChainId>(&chain_id)
                    && self
                        .chain(id)
                        .is_some_and(|c| self.chain_stop_block(c).is_none())
                {
                    self.confirming = Some(StopTarget::Chain(id));
                }
                Vec::new()
            }
            LoopsInput::CancelStop => {
                self.confirming = None;
                Vec::new()
            }
            LoopsInput::ConfirmStop { stop_children } => match self.confirming.take() {
                Some(StopTarget::Loop(id)) if self.loop_stop_block(id).is_none() => {
                    self.write(LoopsWrite::StopLoop { id, stop_children })
                }
                Some(StopTarget::Chain(id))
                    if self
                        .chain(id)
                        .is_some_and(|c| self.chain_stop_block(c).is_none()) =>
                {
                    self.write(LoopsWrite::Chain(id, ChainWrite::Stop))
                }
                _ => Vec::new(),
            },
            LoopsInput::DeleteLoop { loop_id } => match id::<LoopId>(&loop_id)
                .and_then(|id| self.find_loop(id))
                .filter(|item| !item.looped.state.is_active())
            {
                Some(item) => {
                    let id = item.looped.id;
                    self.write(LoopsWrite::DeleteLoop(id))
                }
                None => Vec::new(),
            },
            LoopsInput::SetAutoStartChildren { loop_id, on } => match id::<LoopId>(&loop_id)
                .and_then(|id| self.find_loop(id))
                .filter(|item| item.looped.settings.auto_start_children != on)
            {
                Some(item) => {
                    let id = item.looped.id;
                    self.write(LoopsWrite::LoopSettings(
                        id,
                        LoopSettingsPatch {
                            auto_start_children: Some(on),
                            ..LoopSettingsPatch::default()
                        },
                    ))
                }
                None => Vec::new(),
            },
            LoopsInput::DelegatePlan {
                parent_loop_id,
                plan_id,
            } => match (id::<LoopId>(&parent_loop_id), id::<PlanId>(&plan_id)) {
                (Some(parent), Some(plan))
                    if self.delegate_block(parent).is_none()
                        && self.plan_holder(plan).is_none() =>
                {
                    self.write(LoopsWrite::DelegatePlan {
                        parent,
                        plan_id: plan,
                    })
                }
                _ => Vec::new(),
            },
            LoopsInput::DelegateChain {
                parent_loop_id,
                name,
                plan_ids,
            } => {
                let plans: Option<Vec<PlanId>> = plan_ids.iter().map(|p| id(p)).collect();
                match (id::<LoopId>(&parent_loop_id), plans) {
                    (Some(parent), Some(plan_ids))
                        if !name.trim().is_empty()
                            && !plan_ids.is_empty()
                            && self.delegate_block(parent).is_none() =>
                    {
                        self.write(LoopsWrite::DelegateChain {
                            parent,
                            name: name.trim().to_owned(),
                            plan_ids,
                        })
                    }
                    _ => Vec::new(),
                }
            }
            LoopsInput::CreateChain { name, plan_ids } => {
                let plans: Option<Vec<PlanId>> = plan_ids.iter().map(|p| id(p)).collect();
                match plans {
                    Some(plan_ids) if !name.trim().is_empty() => {
                        self.write(LoopsWrite::CreateChain {
                            name: name.trim().to_owned(),
                            plan_ids,
                        })
                    }
                    _ => Vec::new(),
                }
            }
            LoopsInput::DeleteChain { chain_id } => match id::<ChainId>(&chain_id)
                .and_then(|id| self.chain(id))
                .filter(|c| c.running().is_none())
            {
                Some(chain) => {
                    let id = chain.chain.id;
                    self.write(LoopsWrite::DeleteChain(id))
                }
                None => Vec::new(),
            },
            LoopsInput::Chain { chain_id, input } => match id::<ChainId>(&chain_id) {
                Some(id) => self.chain_input(id, input),
                None => Vec::new(),
            },
            LoopsInput::ToggleRecent => {
                self.recent_open = !self.recent_open;
                Vec::new()
            }
            // Moves between routes: the app's, which holds them.
            LoopsInput::SelectStack { .. }
            | LoopsInput::CloseStack
            | LoopsInput::StepStack { .. } => Vec::new(),
            LoopsInput::OpenAddSlot {
                stack_id,
                parent_plan_id,
            } => self.open_add_slot(&stack_id, parent_plan_id.as_deref()),
            LoopsInput::CloseAddSlot => self.close_add_slot(),
            LoopsInput::StackAction { stack_id, action } => self.stack_action(&stack_id, action),
            LoopsInput::SetFilterText { text } => {
                self.filter.set_text(&text);
                Vec::new()
            }
            LoopsInput::SetFilterState { state } => {
                self.filter.set_state(state);
                Vec::new()
            }
            LoopsInput::SetFilterScope { id } => {
                self.set_filter_scope(&id);
                Vec::new()
            }
            LoopsInput::ClearFilters => {
                self.filter.clear();
                Vec::new()
            }
            LoopsInput::SetMaxConcurrent { slots } => {
                let held = self.overview.as_ref().map(|o| o.max_concurrent);
                let slots = slots.clamp(1, MAX_LOOP_SLOTS as u32);
                if held == Some(slots) {
                    return Vec::new();
                }
                // Shown at once; the reload after the write confirms it.
                if let Some(overview) = &mut self.overview {
                    overview.max_concurrent = slots;
                }
                self.write(LoopsWrite::MaxConcurrent(slots))
            }
        }
    }

    fn chain_write(&mut self, id: ChainId, write: ChainWrite) -> Vec<Effect> {
        self.write(LoopsWrite::Chain(id, write))
    }

    fn settings_write(&mut self, chain: &ChainDetail, patch: ChainSettingsPatch) -> Vec<Effect> {
        if chain.chain.state.is_active() {
            return Vec::new();
        }
        self.chain_write(chain.chain.id, ChainWrite::Settings(patch))
    }

    fn reorder(&mut self, id: ChainId, next: Option<Vec<PlanId>>) -> Vec<Effect> {
        next.map_or_else(Vec::new, |ids| {
            self.chain_write(id, ChainWrite::Reorder(ids))
        })
    }

    fn chain_input(&mut self, chain_id: ChainId, input: ChainInput) -> Vec<Effect> {
        let Some(chain) = self.chain(chain_id).cloned() else {
            return Vec::new();
        };
        let queued = queued_ids(&chain);
        let absent = |id: PlanId| chain.entries.iter().all(|i| i.entry.plan_id != id);
        match input {
            ChainInput::Add { plan_id } => match id::<PlanId>(&plan_id) {
                Some(id) if absent(id) => self.chain_write(chain_id, ChainWrite::Add(vec![id])),
                _ => Vec::new(),
            },
            ChainInput::AddBefore { plan_id, before } => {
                match (id::<PlanId>(&plan_id), id::<PlanId>(&before)) {
                    (Some(id), Some(before)) if absent(id) && queued.contains(&before) => {
                        self.placing = Some((chain_id, id, before));
                        self.chain_write(chain_id, ChainWrite::Add(vec![id]))
                    }
                    _ => Vec::new(),
                }
            }
            ChainInput::Remove { plan_id } => match id::<PlanId>(&plan_id) {
                Some(id) if queued.contains(&id) => {
                    self.chain_write(chain_id, ChainWrite::Remove(id))
                }
                _ => Vec::new(),
            },
            ChainInput::MoveUp { plan_id } => {
                let next = id(&plan_id).and_then(|id| move_by(&queued, id, -1));
                self.reorder(chain_id, next)
            }
            ChainInput::MoveDown { plan_id } => {
                let next = id(&plan_id).and_then(|id| move_by(&queued, id, 1));
                self.reorder(chain_id, next)
            }
            ChainInput::Move { plan_id, before } => {
                let before = before.as_deref().map(id::<PlanId>);
                if before == Some(None) {
                    return Vec::new();
                }
                let next = id(&plan_id).and_then(|id| move_before(&queued, id, before.flatten()));
                self.reorder(chain_id, next)
            }
            ChainInput::SetStack { stack } => self.settings_write(
                &chain,
                ChainSettingsPatch {
                    stack: Some(stack),
                    ..ChainSettingsPatch::default()
                },
            ),
            ChainInput::SetSkipOnFailure { skip } => self.settings_write(
                &chain,
                ChainSettingsPatch {
                    on_failure: Some(if skip {
                        OnFailure::Skip
                    } else {
                        OnFailure::Stop
                    }),
                    ..ChainSettingsPatch::default()
                },
            ),
            ChainInput::SetKeepOrder { keep } => self.settings_write(
                &chain,
                ChainSettingsPatch {
                    keep_order: Some(keep),
                    ..ChainSettingsPatch::default()
                },
            ),
            ChainInput::SetDriver { driver } => {
                let driver = (!driver.is_empty()).then_some(driver);
                if let Some(id) = &driver
                    && (agents::blocked_reason(
                        &self.agents,
                        &self.agents_off,
                        &Self::chain_repositories(&chain),
                        &self.capabilities,
                        id,
                    )
                    .is_some()
                        || !self.capabilities.iter().any(|c| &c.id == id))
                {
                    return Vec::new();
                }
                // The model and effort follow the driver: keep only what it offers.
                let settings = &chain.chain.settings;
                let caps = driver
                    .as_ref()
                    .and_then(|id| self.capabilities.iter().find(|c| &c.id == id));
                let keep_model = settings
                    .model
                    .as_ref()
                    .is_some_and(|m| caps.is_some_and(|c| c.models.iter().any(|o| &o.id == m)));
                let keep_effort = settings
                    .effort
                    .as_ref()
                    .is_some_and(|e| caps.is_some_and(|c| c.efforts.contains(e)));
                let patch = ChainSettingsPatch {
                    driver: driver.map_or(Patch::Clear, Patch::Set),
                    model: if keep_model || settings.model.is_none() {
                        Patch::Keep
                    } else {
                        Patch::Clear
                    },
                    effort: if keep_effort || settings.effort.is_none() {
                        Patch::Keep
                    } else {
                        Patch::Clear
                    },
                    ..ChainSettingsPatch::default()
                };
                self.settings_write(&chain, patch)
            }
            ChainInput::SetModel { model } => {
                let offered = model.as_ref().is_none_or(|id| {
                    self.driver_caps(&chain)
                        .is_some_and(|c| c.models.iter().any(|m| &m.id == id))
                });
                if !offered {
                    return Vec::new();
                }
                self.settings_write(
                    &chain,
                    ChainSettingsPatch {
                        model: model.map_or(Patch::Clear, Patch::Set),
                        ..ChainSettingsPatch::default()
                    },
                )
            }
            ChainInput::SetEffort { effort } => {
                let offered = effort.as_ref().is_none_or(|e| {
                    self.driver_caps(&chain)
                        .is_some_and(|c| c.efforts.contains(e))
                });
                if !offered {
                    return Vec::new();
                }
                self.settings_write(
                    &chain,
                    ChainSettingsPatch {
                        effort: effort.map_or(Patch::Clear, Patch::Set),
                        ..ChainSettingsPatch::default()
                    },
                )
            }
            ChainInput::Start => {
                if self.chain_start_block(&chain).is_some() {
                    return Vec::new();
                }
                self.chain_write(chain_id, ChainWrite::Start)
            }
            ChainInput::Pause => {
                if chain.chain.state != ChainState::Running {
                    return Vec::new();
                }
                self.chain_write(chain_id, ChainWrite::Pause)
            }
            ChainInput::Retry { plan_id } => match id::<PlanId>(&plan_id) {
                Some(id)
                    if chain.entries.iter().any(|i| {
                        i.entry.plan_id == id
                            && matches!(
                                i.entry.state,
                                ChainEntryState::Failed | ChainEntryState::Skipped
                            )
                    }) =>
                {
                    self.chain_write(chain_id, ChainWrite::Retry(id))
                }
                _ => Vec::new(),
            },
            ChainInput::ClearFinished => {
                if chain.entries.iter().any(|i| i.entry.state.is_finished()) {
                    self.chain_write(chain_id, ChainWrite::ClearFinished)
                } else {
                    Vec::new()
                }
            }
            ChainInput::AddUnder {
                plan_ids,
                parent_plan_id,
            } => {
                let parent = match parent_plan_id.as_deref().map(id::<PlanId>) {
                    None => None,
                    Some(Some(p)) if !absent(p) => Some(p),
                    Some(_) => return Vec::new(),
                };
                let mut ids: Vec<PlanId> = Vec::new();
                for plan in plan_ids.iter().filter_map(|p| id::<PlanId>(p)) {
                    if absent(plan) && !ids.contains(&plan) {
                        ids.push(plan);
                    }
                }
                if ids.is_empty() {
                    return Vec::new();
                }
                self.add_slot = None;
                self.chain_write(chain_id, ChainWrite::AddUnder(ids, parent))
            }
            ChainInput::SetParent {
                plan_id,
                parent_plan_id,
            } => {
                let Some(plan) = id::<PlanId>(&plan_id).filter(|p| queued.contains(p)) else {
                    return Vec::new();
                };
                let parent = match parent_plan_id.as_deref().map(id::<PlanId>) {
                    None => None,
                    Some(Some(p)) if !absent(p) => Some(p),
                    Some(_) => return Vec::new(),
                };
                let current = chain.entry(plan).and_then(|i| i.entry.parent_plan_id);
                let nodes = chain.nodes();
                if current == parent
                    || ot_client::domain::check_parent(chain_id, &nodes, plan, parent).is_err()
                {
                    return Vec::new();
                }
                self.chain_write(chain_id, ChainWrite::SetParent(plan, parent))
            }
        }
    }

    fn driver_caps(&self, chain: &ChainDetail) -> Option<&DriverCapabilities> {
        let id = chain.chain.settings.driver.as_deref()?;
        self.capabilities.iter().find(|c| c.id == id)
    }

    fn driver_name(&self, id: &str) -> String {
        self.capabilities
            .iter()
            .find(|c| c.id == id)
            .map_or_else(|| id.to_owned(), |c| c.name.clone())
    }

    /// "Claude Code · Opus · medium" for a driver, model and effort; "Default agent" with none.
    fn run_with(&self, driver: Option<&str>, model: Option<&str>, effort: Option<&str>) -> String {
        let Some(id) = driver else {
            return "Default agent".to_owned();
        };
        let caps = self.capabilities.iter().find(|c| c.id == id);
        let model = model.map(|m| {
            caps.and_then(|c| c.models.iter().find(|o| o.id == m))
                .map_or_else(|| m.to_owned(), |o| o.name.clone())
        });
        let mut parts = vec![self.driver_name(id)];
        parts.extend(model);
        parts.extend(effort.map(str::to_owned));
        parts.join(" · ")
    }

    // ----- what holds what -----

    /// What keeps `plan_id` from a new loop, as the view knows it (decision 4): an active loop,
    /// or a chain entry that is queued, running or failed. The daemon has the last word.
    fn plan_holder(&self, plan_id: PlanId) -> Option<String> {
        let overview = self.overview.as_ref()?;
        if let Some(item) = overview.active.iter().find(|i| i.looped.plan_id == plan_id) {
            return Some(if item.looped.state == LoopState::Running {
                "Loop running".to_owned()
            } else {
                "Waiting for a slot".to_owned()
            });
        }
        overview.chains.iter().find_map(|c| {
            let at = c
                .entries
                .iter()
                .position(|i| i.entry.plan_id == plan_id && i.entry.state.holds_plan())?;
            let name = &c.chain.name;
            Some(match c.entries[at].entry.state {
                ChainEntryState::Running => format!("Running in {name}"),
                ChainEntryState::Failed => format!("Failed in {name}"),
                _ => format!("In {name} · {}", at + 1),
            })
        })
    }

    /// The loops a chain's entries started.
    fn chain_loops(chain: &ChainDetail) -> impl Iterator<Item = LoopId> + '_ {
        chain.entries.iter().filter_map(|i| i.entry.loop_id)
    }

    /// The children of `parent` the view knows of: its loops (not those a chain of it started)
    /// and its chains.
    fn children_of(&self, parent: LoopId) -> (Vec<&LoopItem>, Vec<&ChainDetail>) {
        let Some(overview) = &self.overview else {
            return (Vec::new(), Vec::new());
        };
        let chains: Vec<&ChainDetail> = overview
            .chains
            .iter()
            .filter(|c| c.chain.parent_loop_id == Some(parent))
            .collect();
        let loops = self
            .loops()
            .filter(|item| {
                item.looped.parent_loop_id == Some(parent)
                    && !chains
                        .iter()
                        .any(|c| Self::chain_loops(c).any(|id| id == item.looped.id))
            })
            .collect();
        (loops, chains)
    }

    /// The children a stop with its children would stop: loops active or paused, chains
    /// running, pausing or paused (as `LoopChildren::stoppable` counts them).
    fn stoppable_children(&self, parent: LoopId) -> u32 {
        let (loops, chains) = self.children_of(parent);
        let loops = loops
            .iter()
            .filter(|i| i.looped.state.is_active() || i.looped.state == LoopState::Paused)
            .count();
        let chains = chains
            .iter()
            .filter(|c| {
                matches!(
                    c.chain.state,
                    ChainState::Running | ChainState::Pausing | ChainState::Paused
                )
            })
            .count();
        (loops + chains) as u32
    }

    // ----- why an action is off -----

    fn offline(&self) -> Option<String> {
        (!self.online).then(|| OFFLINE_REASON.to_owned())
    }

    fn loop_stop_block(&self, id: LoopId) -> Option<String> {
        if let Some(reason) = self.offline() {
            return Some(reason);
        }
        match self.find_loop(id).map(|i| i.looped.state) {
            Some(LoopState::Running | LoopState::Waiting | LoopState::Paused) => None,
            Some(_) => Some("The loop isn't running.".to_owned()),
            None => Some("Loading the loops…".to_owned()),
        }
    }

    /// The Start, Retry or Start again a loop offers, if it can start from where it is.
    fn resume_action(&self, item: &LoopItem) -> Option<LoopActionView> {
        let label = match item.looped.state {
            LoopState::Paused => "Start",
            LoopState::Failed => "Retry",
            LoopState::Stopped => "Start again",
            LoopState::Waiting | LoopState::Running | LoopState::Done => return None,
        };
        let reason = self.offline().or_else(|| {
            self.plan_holder(item.looped.plan_id)
                .map(|holder| format!("The plan is busy: {holder}."))
        });
        Some(LoopActionView::new(label, reason))
    }

    fn delegate_block(&self, parent: LoopId) -> Option<String> {
        if let Some(reason) = self.offline() {
            return Some(reason);
        }
        let Some(item) = self.find_loop(parent) else {
            return Some("Loading the loops…".to_owned());
        };
        if item.looped.state == LoopState::Done {
            return Some("The loop is done.".to_owned());
        }
        if item.looped.depth >= MAX_LOOP_DEPTH {
            return Some(format!(
                "Loops {MAX_LOOP_DEPTH} levels deep cannot delegate."
            ));
        }
        let (loops, chains) = self.children_of(parent);
        if (loops.len() + chains.len()) as i64 >= MAX_CHILDREN_PER_LOOP {
            return Some(format!(
                "A loop has at most {MAX_CHILDREN_PER_LOOP} children."
            ));
        }
        None
    }

    fn chain_start_block(&self, chain: &ChainDetail) -> Option<String> {
        if let Some(reason) = self.offline() {
            return Some(reason);
        }
        if chain.chain.stop_requested_at.is_some() {
            return Some("The chain is still stopping. Try again in a moment.".to_owned());
        }
        if chain.chain.state == ChainState::Running {
            return Some("The chain is already running.".to_owned());
        }
        if chain.next_queued().is_none() {
            return Some("Add a plan to the chain first.".to_owned());
        }
        None
    }

    fn chain_stop_block(&self, chain: &ChainDetail) -> Option<String> {
        if let Some(reason) = self.offline() {
            return Some(reason);
        }
        match chain.chain.state {
            ChainState::Running | ChainState::Pausing | ChainState::Paused => None,
            ChainState::Idle | ChainState::Stopped => Some("The chain isn't running.".to_owned()),
        }
    }

    // ----- views -----

    /// Mark the plan rows a loop or chain holds and say whether a loop can start for each.
    pub(crate) fn decorate(&self, view: &mut PlansView) {
        let mark = |row: &mut PlanRowView| self.mark(row);
        view.rows.iter_mut().for_each(mark);
        for group in &mut view.groups {
            group.rows.iter_mut().for_each(mark);
        }
        view.selection = self.selection_view();
    }

    /// The same for a project page's plans.
    pub(crate) fn decorate_project(&self, view: &mut crate::projects::ProjectDetailView) {
        let mark = |row: &mut PlanRowView| self.mark(row);
        view.plans.iter_mut().for_each(mark);
        for group in &mut view.plan_groups {
            group.rows.iter_mut().for_each(|r| mark(&mut r.row));
        }
        view.selection = self.selection_view();
    }

    fn mark(&self, row: &mut PlanRowView) {
        let holder = row.id.parse().ok().and_then(|id| self.plan_holder(id));
        row.can_start_loop = holder.is_none()
            && self.online
            && self.overview.is_some()
            && !matches!(row.state.group, crate::plan_state::PlanGroup::Completed);
        row.loop_label = holder;
        row.selected = row.id.parse().is_ok_and(|id| self.selection.contains(id));
    }

    /// The multi-select bar of a plans list.
    fn selection_view(&self) -> PlanSelectionView {
        self.selection.view(self.online && self.overview.is_some())
    }

    /// The tooltip for Start loop on a plan's detail when every slot is taken: it will queue.
    pub(crate) fn full_slots_tip(&self) -> Option<String> {
        let overview = self.overview.as_ref()?;
        (overview.max_concurrent > 0 && overview.slots_in_use() >= overview.max_concurrent as usize)
            .then(|| {
                format!(
                    "All {} loop {} busy; it starts when one frees up",
                    overview.max_concurrent,
                    if overview.max_concurrent == 1 {
                        "slot is"
                    } else {
                        "slots are"
                    }
                )
            })
    }

    fn loop_row(&self, item: &LoopItem) -> LoopRowView {
        let looped = &item.looped;
        let state = loop_state(looped.state);
        let waiting_place = self.overview.as_ref().and_then(|o| {
            o.active
                .iter()
                .filter(|i| i.looped.state == LoopState::Waiting)
                .position(|i| i.looped.id == looped.id)
        });
        let (status, tone) = match looped.state {
            LoopState::Running if item.tasks_total > 0 => (
                format!(
                    "Running · task {} of {}",
                    task_position(item.tasks_done, item.tasks_total),
                    item.tasks_total
                ),
                Tone::Active,
            ),
            LoopState::Running => ("Running".to_owned(), Tone::Active),
            LoopState::Waiting => (
                waiting_place.map_or_else(
                    || "Waiting for a slot".to_owned(),
                    |at| format!("Waiting for a slot · {} in line", ordinal(at as u32 + 1)),
                ),
                Tone::Neutral,
            ),
            LoopState::Paused if looped.parent_loop_id.is_some() => {
                ("Proposed".to_owned(), Tone::Warning)
            }
            LoopState::Paused => ("Paused".to_owned(), Tone::Warning),
            LoopState::Done => (
                format!("Done · {} of {} tasks", item.tasks_done, item.tasks_total),
                Tone::Success,
            ),
            LoopState::Failed => ("Failed".to_owned(), Tone::Danger),
            LoopState::Stopped => ("Stopped".to_owned(), Tone::Neutral),
        };
        let (loops, chains) = self.children_of(looped.id);
        LoopRowView {
            loop_id: looped.id.to_string(),
            plan_id: looped.plan_id.to_string(),
            title: item.title.clone(),
            state,
            status,
            tone,
            progress: (looped.state == LoopState::Running)
                .then(|| fraction(item.tasks_done, item.tasks_total)),
            origin_label: origin_label(looped.origin),
            settings_label: self.run_with(
                looped.settings.driver.as_deref(),
                looped.settings.model.as_deref(),
                looped.settings.effort.as_deref(),
            ),
            failure: looped.failure_reason.clone(),
            run_id: item.run_id.map(|id| id.to_string()),
            attempts: item.attempts,
            attempts_label: (item.attempts > 1).then(|| format!("Attempt {}", item.attempts)),
            chain_name: item
                .chain_id
                .and_then(|id| self.chain(id))
                .map(|c| c.chain.name.clone()),
            auto_start_children: looped.settings.auto_start_children,
            children: (loops.len() + chains.len()) as u32,
            stop: LoopActionView::new("Stop loop", self.loop_stop_block(looped.id)),
            resume: self.resume_action(item),
            can_delete: !looped.state.is_active() && self.online,
            delegate: LoopActionView::new("Delegate", self.delegate_block(looped.id)),
        }
    }

    fn chain_row(chain: &ChainDetail) -> ChainRowView {
        let phase = phase(chain.chain.state);
        let (status_label, tone) = phase_pill(phase);
        ChainRowView {
            chain_id: chain.chain.id.to_string(),
            name: chain.chain.name.clone(),
            phase,
            status_label,
            tone,
            summary: chain_summary(chain),
            origin_label: origin_label(chain.chain.origin),
        }
    }

    /// The lineage tree: the active and paused loops and the chains in play, each parent before
    /// its children. A loop a chain started is drawn in that chain's editor, so the tree lists
    /// the children of each of the chain's loops under the chain. A child whose parent is not in
    /// the tree (finished, or deleted) is a root.
    fn tree(&self) -> Vec<LoopNodeView> {
        let Some(overview) = &self.overview else {
            return Vec::new();
        };
        let chains: Vec<&ChainDetail> = overview
            .chains
            .iter()
            .filter(|c| chain_in_play(c))
            .collect();
        let chained: HashSet<LoopId> = overview.chains.iter().flat_map(Self::chain_loops).collect();
        let loops: Vec<&LoopItem> = overview
            .active
            .iter()
            .chain(&overview.paused)
            .filter(|i| i.chain_id.is_none() && !chained.contains(&i.looped.id))
            .collect();
        let mut reachable: HashSet<LoopId> = loops.iter().map(|i| i.looped.id).collect();
        reachable.extend(chains.iter().flat_map(|c| Self::chain_loops(c)));
        let is_root = |parent: Option<LoopId>| parent.is_none_or(|p| !reachable.contains(&p));

        let mut out = Vec::new();
        let mut seen_loops = HashSet::new();
        let mut seen_chains = HashSet::new();
        let mut walk = Walk {
            model: self,
            loops: &loops,
            chains: &chains,
            out: &mut out,
            seen_loops: &mut seen_loops,
            seen_chains: &mut seen_chains,
        };
        for item in &loops {
            if is_root(item.looped.parent_loop_id) {
                walk.add_loop(item, 0);
            }
        }
        for chain in &chains {
            if is_root(chain.chain.parent_loop_id) {
                walk.add_chain(chain, 0);
            }
        }
        out
    }

    fn settings_view(&self, chain: &ChainDetail) -> ChainSettingsView {
        let settings = &chain.chain.settings;
        let working = chain.chain.state.is_active();
        let caps = self.driver_caps(chain);
        let selected = settings.driver.as_deref().unwrap_or("");
        let mut drivers = vec![DriverChoiceView {
            id: String::new(),
            name: "Automatic".to_owned(),
            label: "Automatic".to_owned(),
            selected: settings.driver.is_none(),
            can_select: true,
            disabled_reason: None,
        }];
        drivers.extend(agents::driver_choices(
            &self.capabilities,
            &self.agents,
            &self.agents_off,
            &Self::chain_repositories(chain),
            selected,
        ));
        let editable = !working && self.online && self.agents_loaded;
        let disabled_reason = if working {
            Some(
                "Settings apply from the next plan; pause or stop the chain to change them."
                    .to_owned(),
            )
        } else if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if !self.agents_loaded {
            Some("Loading the agents…".to_owned())
        } else {
            None
        };
        let failure = if settings.on_failure == OnFailure::Skip {
            "skips a plan that fails"
        } else {
            "stops if a plan fails"
        };
        let stacking = if settings.stack {
            "Stacking on"
        } else {
            "Stacking off"
        };
        ChainSettingsView {
            stack: settings.stack,
            skip_on_failure: settings.on_failure == OnFailure::Skip,
            keep_order: settings.keep_order,
            drivers,
            models: run_config::choices(
                caps.into_iter()
                    .flat_map(|c| &c.models)
                    .filter(|m| m.offered(settings.model.as_deref()))
                    .map(|m| (m.id.clone(), m.name.clone())),
                settings.model.as_deref(),
                "Automatic",
            ),
            efforts: run_config::choices(
                caps.into_iter()
                    .flat_map(|c| c.efforts.iter().map(|e| (e.clone(), e.clone()))),
                settings.effort.as_deref(),
                "Automatic",
            ),
            editable,
            disabled_reason,
            summary: vec![
                format!("{stacking} · {failure}"),
                self.run_with(
                    settings.driver.as_deref(),
                    settings.model.as_deref(),
                    settings.effort.as_deref(),
                ),
            ],
        }
    }

    /// One chain's editor.
    #[must_use]
    pub fn chain_panel(&self, chain: &ChainDetail) -> ChainPanelView {
        let queued = queued_ids(chain);
        let cards: Vec<ChainCardView> = (0..chain.entries.len())
            .map(|i| card(chain, i, &queued, self.pr_url(&chain.entries[i])))
            .collect();
        let segments: Vec<ChainSegmentView> = chain
            .entries
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let state = card_state(item.entry.state);
                let progress = match state {
                    ChainCardState::Done => 1.0,
                    ChainCardState::Running => fraction(item.tasks_done, item.tasks_total),
                    _ => 0.0,
                };
                ChainSegmentView {
                    plan_id: item.entry.plan_id.to_string(),
                    weight: item.tasks_total.max(1),
                    progress,
                    state,
                    label: format!(
                        "Plan {}: {} of {} tasks done",
                        i + 1,
                        item.tasks_done,
                        item.tasks_total
                    ),
                }
            })
            .collect();
        let plan_count = chain.entries.len() as u32;
        let phase = phase(chain.chain.state);
        let (status_label, tone) = phase_pill(phase);
        let working = chain.chain.state.is_active();
        let start_label = match chain.chain.state {
            ChainState::Pausing => "Keep going",
            ChainState::Paused | ChainState::Stopped => "Resume chain",
            _ => "Start chain",
        };
        let pause_block = self.offline().or_else(|| match chain.chain.state {
            ChainState::Running => None,
            ChainState::Pausing => {
                Some("The chain will pause once its running plans finish.".to_owned())
            }
            _ => Some("The chain isn't running.".to_owned()),
        });
        ChainPanelView {
            chain_id: chain.chain.id.to_string(),
            name: chain.chain.name.clone(),
            phase,
            status_label,
            tone,
            summary: chain_summary(chain),
            origin_label: origin_label(chain.chain.origin),
            plan_count,
            task_count: chain.entries.iter().map(|i| i.tasks_total).sum(),
            tasks_done: chain.entries.iter().map(|i| i.tasks_done).sum(),
            segments,
            base_label: "main".to_owned(),
            drop_label: if plan_count == 0 {
                "Add plans to start the chain".to_owned()
            } else {
                format!("Add a plan to run after {plan_count}")
            },
            empty_hint: (plan_count == 0)
                .then(|| "or choose Add to it from a plan's menu".to_owned()),
            settings: self.settings_view(chain),
            start: LoopActionView::new(start_label, self.chain_start_block(chain)),
            pause: LoopActionView::new("Pause after the running plans", pause_block),
            stop: LoopActionView::new("Stop chain", self.chain_stop_block(chain)),
            can_clear_finished: !working
                && chain.entries.iter().any(|i| i.entry.state.is_finished()),
            can_delete: chain.running().is_none() && self.online,
            can_add: self.online,
            cards,
        }
    }

    fn confirm_view(&self) -> Option<LoopStopConfirmView> {
        match self.confirming? {
            StopTarget::Loop(id) => {
                let children = self.stoppable_children(id);
                let message = if children == 0 {
                    "Its attempt in hand is cancelled now. Work already pushed is kept.".to_owned()
                } else {
                    format!(
                        "Its attempt in hand is cancelled now. Work already pushed is kept. Its {} keep going unless you stop them too.",
                        plural(children, "child", "children")
                    )
                };
                Some(LoopStopConfirmView {
                    heading: "Stop the loop?".to_owned(),
                    message,
                    confirm_label: "Stop loop".to_owned(),
                    cancel_label: "Keep running".to_owned(),
                    also_stop_children_label: (children > 0).then(|| {
                        format!("Also stop {}", plural(children, "child", "children"))
                    }),
                })
            }
            StopTarget::Chain(_) => Some(LoopStopConfirmView {
                heading: "Stop the chain?".to_owned(),
                message: "The plan that is running is cancelled now and the plans after it stay queued. Work already pushed is kept.".to_owned(),
                confirm_label: "Stop chain".to_owned(),
                cancel_label: "Keep running".to_owned(),
                also_stop_children_label: None,
            }),
        }
    }

    /// The Loops view as a UI draws it.
    #[must_use]
    pub fn view(&self) -> LoopsView {
        let Some(overview) = &self.overview else {
            return LoopsView {
                loaded: false,
                slots_used: 0,
                slots_total: 0,
                slots_label: String::new(),
                slots_max: MAX_LOOP_SLOTS as u32,
                waiting_label: None,
                tree: Vec::new(),
                empty_hint: None,
                recent: Vec::new(),
                recent_open: self.recent_open,
                recent_label: "Recent".to_owned(),
                chains: Vec::new(),
                confirm_stop: None,
                keep_awake: None,
                busy: false,
                can_create: false,
                plan_choices: Vec::new(),
                groups: Vec::new(),
                filters: self.filter_view(&[]),
                stacks_empty_hint: None,
                panel: None,
                key_hints: Vec::new(),
            };
        };
        let used = overview.slots_in_use() as u32;
        let waiting = overview.waiting() as u32;
        let tree = self.tree();
        let recent: Vec<LoopRowView> = overview.recent.iter().map(|i| self.loop_row(i)).collect();
        let (groups, filters, panel) = self.stacks_view();
        LoopsView {
            stacks_empty_hint: (groups.is_empty() && filters.no_match.is_none())
                .then(|| "No stacks yet. Start a plan, or make a stack of plans.".to_owned()),
            key_hints: self.stack_key_hints(!groups.is_empty()),
            groups,
            filters,
            panel,
            loaded: true,
            slots_used: used,
            slots_total: overview.max_concurrent,
            slots_label: format!(
                "{used} of {}",
                plural(overview.max_concurrent, "slot", "slots")
            ),
            slots_max: MAX_LOOP_SLOTS as u32,
            waiting_label: (waiting > 0).then(|| format!("{waiting} waiting for a slot")),
            empty_hint: tree
                .is_empty()
                .then(|| "No loops running. Start one from a plan.".to_owned()),
            tree,
            recent_label: if recent.is_empty() {
                "Recent".to_owned()
            } else {
                format!("Recent · {}", recent.len())
            },
            recent,
            recent_open: self.recent_open,
            chains: overview
                .chains
                .iter()
                .map(|c| self.chain_panel(c))
                .collect(),
            confirm_stop: self.confirm_view(),
            keep_awake: self
                .working()
                .then(|| "Keeps this Mac awake while loops run".to_owned()),
            busy: self.writing > 0,
            can_create: self.online,
            plan_choices: Vec::new(),
        }
    }
}

/// The lineage tree's depth-first walk; a loop or chain seen once is never drawn again, so a
/// cycle in stale data cannot loop forever.
struct Walk<'a> {
    model: &'a LoopsModel,
    loops: &'a [&'a LoopItem],
    chains: &'a [&'a ChainDetail],
    out: &'a mut Vec<LoopNodeView>,
    seen_loops: &'a mut HashSet<LoopId>,
    seen_chains: &'a mut HashSet<ChainId>,
}

impl Walk<'_> {
    fn add_loop(&mut self, item: &LoopItem, depth: u32) {
        if !self.seen_loops.insert(item.looped.id) {
            return;
        }
        self.out.push(LoopNodeView::Loop {
            depth,
            row: self.model.loop_row(item),
        });
        self.add_children(item.looped.id, depth + 1);
    }

    fn add_chain(&mut self, chain: &ChainDetail, depth: u32) {
        if !self.seen_chains.insert(chain.chain.id) {
            return;
        }
        self.out.push(LoopNodeView::Chain {
            depth,
            chain: LoopsModel::chain_row(chain),
        });
        for loop_id in LoopsModel::chain_loops(chain) {
            if self.seen_loops.insert(loop_id) {
                self.add_children(loop_id, depth + 1);
            }
        }
    }

    fn add_children(&mut self, parent: LoopId, depth: u32) {
        let loops: Vec<&LoopItem> = self
            .loops
            .iter()
            .copied()
            .filter(|i| i.looped.parent_loop_id == Some(parent))
            .collect();
        for item in loops {
            self.add_loop(item, depth);
        }
        let chains: Vec<&ChainDetail> = self
            .chains
            .iter()
            .copied()
            .filter(|c| c.chain.parent_loop_id == Some(parent))
            .collect();
        for chain in chains {
            self.add_chain(chain, depth);
        }
    }
}

#[cfg(test)]
mod tests;
