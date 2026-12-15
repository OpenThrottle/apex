//! The Loops route as stacks (plan 01a25910): a flat list with one row per stack, grouped by what
//! the user must do (decision 7), and the open stack's tree for its detail route.
//!
//! A **stack** is a chain: plans that start from `main`, each with plans stacked beneath it. A
//! loop on its own (not started by a chain, nor delegated by a plan the view shows) is a stack of
//! one plan, so the list has one row type. What a plan delegated is a node directly beneath it,
//! drawn dashed (decision 3); a delegated chain is one node, and opens as its own stack.
//!
//! The copy says "stack" where the API says "chain".

use std::collections::{HashMap, HashSet};

use ot_client::domain::{
    ChainEntryState, ChainId, ChainState, DelegatedProgress, LoopId, LoopState, OnFailure, PlanId,
    RepositoryId, TreeProgress, held_entries,
};
use ot_client::{ChainDetail, ChainItem, DelegatedItem, DelegatedWork, LoopItem, LoopsOverview};

use super::{
    ChainInput, ChainSettingsView, LoopActionView, LoopsFilterView, LoopsModel, LoopsWrite,
    StackFilterState, chain_summary, fraction, id, origin_label, plural, task_position,
};
use crate::chat_ref::CopyActionView;
use crate::common::Tone;
use crate::effect::Effect;
use crate::projects::ProjectKeyHintView;

// ----- the view -----

/// What the user must do about a stack: the main list's groups, in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StackGroup {
    /// A plan failed, delegated work failed or waits as a proposal, or the stack is paused or
    /// stopped with plans left.
    NeedsYou,
    Running,
    /// Being built: nothing has started yet.
    NotStarted,
    /// Everything settled. Folded until opened.
    Recent,
}

impl StackGroup {
    const ALL: [Self; 4] = [
        Self::NeedsYou,
        Self::Running,
        Self::NotStarted,
        Self::Recent,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Running => "Running",
            Self::NotStarted => "Not started",
            Self::Recent => "Recent",
        }
    }
}

/// Where one plan of a stack is: a node's state, and one cell of a row's strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StackNodeState {
    /// Waits for the plan above it, or for the stack to start.
    Queued,
    /// Waits beneath a failed plan: nothing starts it until that plan is retried or removed.
    Held,
    /// Started, waiting for a slot.
    Waiting,
    Running,
    /// A proposal, or a loop held back: waits for the user to start it.
    Paused,
    Done,
    Failed,
    Skipped,
    Stopped,
}

/// What a node is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackNodeKind {
    /// A plan of the stack.
    Plan,
    /// A plan or a chain a running plan delegated: drawn dashed, beneath its delegator.
    Delegated,
}

/// One plan of the open stack's tree.
#[derive(Clone, Debug, PartialEq)]
pub struct StackNodeView {
    /// Unique within the tree: the plan's id for a plan of the stack, `loop:<id>` or
    /// `chain:<id>` for delegated work.
    pub key: String,
    pub kind: StackNodeKind,
    pub plan_id: Option<String>,
    /// Its loop, once it has one.
    pub loop_id: Option<String>,
    pub title: String,
    pub state: StackNodeState,
    /// "Running · task 2 of 5", "Waiting for a slot", "Held: “Auth” failed", "feature · 4 tasks".
    pub status: String,
    pub tone: Tone,
    /// The running plan's bar, 0.0 to 1.0.
    pub progress: Option<f32>,
    /// "from main", "stacks on “Auth”", "stacked on “Auth”", "delegated by “Auth”".
    pub relation: String,
    /// Why it failed, was skipped or stopped.
    pub failure: Option<String>,
    /// "Draft PR #12", and its link (see [`super::ChainCardView::pr_label`]).
    pub pr_label: Option<String>,
    pub pr_url: Option<String>,
    /// The run to open ("View run").
    pub run_id: Option<String>,
    /// A delegated chain: the stack to open (its id as [`StackRowView::stack_id`]).
    pub open_stack: Option<String>,
    /// "+": stack a plan on this one ([`super::LoopsInput::OpenAddSlot`]).
    pub can_stack_on: bool,
    /// Queued: it can be dragged onto another plan, and removed.
    pub can_move: bool,
    /// Alt+Right: the queued sibling just above it, to stack it on.
    pub indent_parent: Option<String>,
    /// Alt+Left: it stacks on a plan, so it can move up a level, onto `outdent_parent`
    /// (`None`: `main`).
    pub can_outdent: bool,
    pub outdent_parent: Option<String>,
    pub can_remove: bool,
    /// A failed or skipped plan can be queued again.
    pub can_retry: bool,
    /// A delegated loop's (or a lone loop's) Start, Retry or Start again.
    pub resume: Option<LoopActionView>,
}

impl StackNodeView {
    /// What its menu copies: its loop's id, or a delegated chain's. Empty before it has a loop.
    #[must_use]
    pub fn copy_actions(&self) -> Vec<CopyActionView> {
        let chain = self.open_stack.as_deref().and_then(StackKey::parse);
        match (&self.loop_id, chain) {
            (Some(loop_id), _) => vec![copy_id(loop_id, "loop id")],
            (None, Some(key)) => vec![key.copy_id()],
            (None, None) => Vec::new(),
        }
    }
}

/// A dashed slot that adds a plan: the one at the bottom of the tree (it starts from `main`),
/// or the one "+" opened beneath a plan, after its children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackAddSlotView {
    /// The plan it stacks on; `None` starts from `main`.
    pub parent_plan_id: Option<String>,
    /// "Add a plan off main", "Stack a plan on “Auth”".
    pub label: String,
    /// Its plan picker is showing (always, for a slot "+" opened).
    pub open: bool,
    /// Plans can be added now.
    pub enabled: bool,
}

/// What a tree row draws.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum StackTreeItemView {
    Node(StackNodeView),
    AddSlot(StackAddSlotView),
}

/// One row of the open stack's tree, in drawing order: a parent before its children, which sit
/// one `depth` deeper. `main` is the column's root above depth 0.
#[derive(Clone, Debug, PartialEq)]
pub struct StackTreeRowView {
    pub depth: u32,
    /// The last of its siblings: its connector ends here (└) rather than going on (├).
    pub last: bool,
    /// One per column left of its own, outermost first: whether a vertical line passes through
    /// (that column's ancestor has siblings still to come).
    pub rails: Vec<bool>,
    /// Rows sit beneath it: draw its line down.
    pub has_children: bool,
    pub item: StackTreeItemView,
}

/// The open stack's counts, for its header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackCountsView {
    /// Its plans, delegated ones not counted.
    pub plans: u32,
    pub delegated: u32,
    pub running: u32,
    pub waiting: u32,
    pub queued: u32,
    pub held: u32,
    pub done: u32,
    pub failed: u32,
    /// "5 plans · 2 running · 1 held · 1 failed · 1 done".
    pub label: String,
}

/// What a stack's footer button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackAction {
    /// Start, resume, keep going, retry or start again.
    Start,
    /// Start every failed or stopped loop of the stack again; done ones stay.
    Restart,
    Pause,
    /// Asks first.
    Stop,
    ClearFinished,
    Delete,
}

/// One footer button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackActionView {
    pub action: StackAction,
    pub label: String,
    pub enabled: bool,
    pub reason: Option<String>,
}

/// One stack as a row of the main list.
#[derive(Clone, Debug, PartialEq)]
pub struct StackRowView {
    /// `chain:<id>` or `loop:<id>`: what [`super::LoopsInput::SelectStack`] takes.
    pub stack_id: String,
    /// The chain's name, or the lone loop's plan title.
    pub name: String,
    pub group: StackGroup,
    /// It is the stack last opened.
    pub selected: bool,
    pub plans: u32,
    /// Plans that start from `main`.
    pub branches: u32,
    pub delegated: u32,
    /// Plans of it running in a slot now.
    pub slots: u32,
    /// "4 plans · 2 branches off main · 1 delegated · 2 slots".
    pub shape: String,
    /// "“Auth” failed · 2 plans held", "2 running · 1 queued", "Not started", "Done".
    pub status: String,
    pub tone: Tone,
    /// Each plan's state, delegated ones included, in tree order.
    pub strip: Vec<StackNodeState>,
    /// "Delegated by an agent".
    pub origin_label: Option<String>,
}

/// One group of the main list.
#[derive(Clone, Debug, PartialEq)]
pub struct StackGroupView {
    pub group: StackGroup,
    pub label: String,
    pub count: u32,
    /// Its rows are hidden (Recent, until opened).
    pub folded: bool,
    pub rows: Vec<StackRowView>,
}

/// The open stack, for its detail route: the tree, and the sidebar's settings and actions.
#[derive(Clone, Debug, PartialEq)]
pub struct StackPanelView {
    pub stack_id: String,
    /// The chain's id; `None` for a lone loop.
    pub chain_id: Option<String>,
    pub name: String,
    pub group: StackGroup,
    /// The pill: "Needs you", "Running", "Pausing", "Not started", "Done", "Stopped".
    pub status_label: String,
    pub tone: Tone,
    /// The row's status line.
    pub status: String,
    pub origin_label: Option<String>,
    pub counts: StackCountsView,
    /// The tree's root: "main".
    pub base_label: String,
    pub rows: Vec<StackTreeRowView>,
    /// How the tree runs, one line each.
    pub rules: Vec<String>,
    /// A chain's settings; `None` for a lone loop.
    pub settings: Option<ChainSettingsView>,
    pub actions: Vec<StackActionView>,
    /// The detail route's keys.
    pub key_hints: Vec<ProjectKeyHintView>,
}

impl StackPanelView {
    /// What the open stack's menu copies: the chain's id, or a lone loop's.
    #[must_use]
    pub fn copy_actions(&self) -> Vec<CopyActionView> {
        StackKey::parse(&self.stack_id)
            .map(StackKey::copy_id)
            .into_iter()
            .collect()
    }
}

/// The "Copy id" action; `what` follows "Copied " in the toast.
pub(super) fn copy_id(id: &str, what: &str) -> CopyActionView {
    CopyActionView {
        label: "Copy id".to_owned(),
        text: id.to_owned(),
        toast_label: what.to_owned(),
    }
}

/// What a Restart starts again. A chain's entry holds its plan, so `loop.resume` refuses that
/// entry's loop: it is queued again (`chain.retry`), then its chain starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StackRestart {
    /// The chains to start, each with its failed plans to queue again, in tree order.
    pub chains: Vec<(ChainId, Vec<PlanId>)>,
    /// The loops no chain drives, to resume.
    pub loops: Vec<LoopId>,
}

impl StackRestart {
    fn is_empty(&self) -> bool {
        self.chains.is_empty() && self.loops.is_empty()
    }
}

// ----- which stack -----

/// A stack: a chain, or a lone loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum StackKey {
    Chain(ChainId),
    Loop(LoopId),
}

impl StackKey {
    pub(crate) fn id(self) -> String {
        match self {
            Self::Chain(id) => format!("chain:{id}"),
            Self::Loop(id) => format!("loop:{id}"),
        }
    }

    fn copy_id(self) -> CopyActionView {
        match self {
            Self::Chain(id) => copy_id(&id.to_string(), "stack id"),
            Self::Loop(id) => copy_id(&id.to_string(), "loop id"),
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (kind, rest) = text.split_once(':')?;
        match kind {
            "chain" => id(rest).map(Self::Chain),
            "loop" => id(rest).map(Self::Loop),
            _ => None,
        }
    }
}

/// The add slot "+" opened: in which chain, beneath which plan (`None`: the slot off `main`).
pub(crate) type AddSlot = (ChainId, Option<PlanId>);

// ----- building -----

/// A node before its connectors are known.
enum Draft {
    Node(Box<StackNodeView>, Vec<Draft>),
    Slot(StackAddSlotView),
}

/// The tree's rows from its drafts, each with its connector flags.
fn flatten(drafts: Vec<Draft>, depth: u32, rails: &[bool], out: &mut Vec<StackTreeRowView>) {
    let count = drafts.len();
    for (i, draft) in drafts.into_iter().enumerate() {
        let last = i + 1 == count;
        match draft {
            Draft::Node(node, children) => {
                out.push(StackTreeRowView {
                    depth,
                    last,
                    rails: rails.to_vec(),
                    has_children: !children.is_empty(),
                    item: StackTreeItemView::Node(*node),
                });
                let mut inner = rails.to_vec();
                inner.push(!last);
                flatten(children, depth + 1, &inner, out);
            }
            Draft::Slot(slot) => out.push(StackTreeRowView {
                depth,
                last,
                rails: rails.to_vec(),
                has_children: false,
                item: StackTreeItemView::AddSlot(slot),
            }),
        }
    }
}

fn quoted(title: &str) -> String {
    format!("“{title}”")
}

const fn loop_node_state(state: LoopState) -> StackNodeState {
    match state {
        LoopState::Paused => StackNodeState::Paused,
        LoopState::Waiting => StackNodeState::Waiting,
        LoopState::Running => StackNodeState::Running,
        LoopState::Done => StackNodeState::Done,
        LoopState::Failed => StackNodeState::Failed,
        LoopState::Stopped => StackNodeState::Stopped,
    }
}

const fn delegated_state(progress: DelegatedProgress) -> StackNodeState {
    match progress {
        DelegatedProgress::Running => StackNodeState::Running,
        DelegatedProgress::Paused => StackNodeState::Paused,
        DelegatedProgress::Done => StackNodeState::Done,
        DelegatedProgress::Failed => StackNodeState::Failed,
    }
}

const fn state_tone(state: StackNodeState) -> Tone {
    match state {
        StackNodeState::Queued | StackNodeState::Waiting | StackNodeState::Stopped => Tone::Neutral,
        StackNodeState::Running => Tone::Active,
        StackNodeState::Held | StackNodeState::Paused | StackNodeState::Skipped => Tone::Warning,
        StackNodeState::Done => Tone::Success,
        StackNodeState::Failed => Tone::Danger,
    }
}

fn pr_label(number: Option<i64>, url: Option<&String>) -> Option<String> {
    match (number, url) {
        (Some(n), _) => Some(format!("Draft PR #{n}")),
        (None, Some(_)) => Some("Draft PR".to_owned()),
        (None, None) => None,
    }
}

/// What a stack's tree holds, to count and to summarise.
struct Tree {
    rows: Vec<StackTreeRowView>,
}

impl Tree {
    fn nodes(&self) -> impl Iterator<Item = &StackNodeView> {
        self.rows.iter().filter_map(|row| match &row.item {
            StackTreeItemView::Node(node) => Some(node),
            StackTreeItemView::AddSlot(_) => None,
        })
    }

    fn roots(&self) -> u32 {
        self.rows
            .iter()
            .filter(|row| row.depth == 0 && matches!(row.item, StackTreeItemView::Node(_)))
            .count() as u32
    }

    fn strip(&self) -> Vec<StackNodeState> {
        self.nodes().map(|n| n.state).collect()
    }

    fn counts(&self) -> StackCountsView {
        let mut counts = StackCountsView {
            plans: 0,
            delegated: 0,
            running: 0,
            waiting: 0,
            queued: 0,
            held: 0,
            done: 0,
            failed: 0,
            label: String::new(),
        };
        for node in self.nodes() {
            match node.kind {
                StackNodeKind::Plan => counts.plans += 1,
                StackNodeKind::Delegated => counts.delegated += 1,
            }
            match node.state {
                StackNodeState::Running => counts.running += 1,
                StackNodeState::Waiting => counts.waiting += 1,
                StackNodeState::Queued | StackNodeState::Paused => counts.queued += 1,
                StackNodeState::Held => counts.held += 1,
                StackNodeState::Done => counts.done += 1,
                StackNodeState::Failed => counts.failed += 1,
                StackNodeState::Skipped | StackNodeState::Stopped => {}
            }
        }
        let mut parts = vec![plural(counts.plans, "plan", "plans")];
        if counts.delegated > 0 {
            parts.push(format!("{} delegated", counts.delegated));
        }
        for (n, what) in [
            (counts.running, "running"),
            (counts.waiting, "waiting for a slot"),
            (counts.queued, "queued"),
            (counts.held, "held"),
            (counts.failed, "failed"),
            (counts.done, "done"),
        ] {
            if n > 0 {
                parts.push(format!("{n} {what}"));
            }
        }
        counts.label = parts.join(" · ");
        counts
    }

    /// "2 running · 1 waiting for a slot · 3 queued", running work only.
    fn activity(&self) -> String {
        let counts = self.counts();
        let mut parts = Vec::new();
        for (n, what) in [
            (counts.running, "running"),
            (counts.waiting, "waiting for a slot"),
            (counts.queued + counts.held, "queued"),
        ] {
            if n > 0 {
                parts.push(format!("{n} {what}"));
            }
        }
        if parts.is_empty() {
            "Finishing".to_owned()
        } else {
            parts.join(" · ")
        }
    }

    /// Why the stack needs the user, from the first node that does, in tree order.
    fn needs_you_note(&self) -> Option<(String, Tone)> {
        let held = self
            .nodes()
            .filter(|n| n.state == StackNodeState::Held)
            .count() as u32;
        let failed = self.nodes().find(|n| n.state == StackNodeState::Failed);
        if let Some(node) = failed {
            let mut note = match node.kind {
                StackNodeKind::Plan => format!("{} failed", quoted(&node.title)),
                StackNodeKind::Delegated => format!("Delegated {} failed", quoted(&node.title)),
            };
            if held > 0 {
                note.push_str(&format!(" · {} held", plural(held, "plan", "plans")));
            }
            return Some((note, Tone::Danger));
        }
        self.nodes()
            .find(|n| n.state == StackNodeState::Paused && n.kind == StackNodeKind::Delegated)
            .map(|n| {
                (
                    format!("{} is proposed: start it or remove it", quoted(&n.title)),
                    Tone::Warning,
                )
            })
    }
}

/// One row's facts before it is drawn: its key, group, sort key and tree.
pub(super) struct Built {
    key: StackKey,
    name: String,
    group: StackGroup,
    status: String,
    tone: Tone,
    origin_label: Option<String>,
    slots: u32,
    /// Oldest first in the live groups; newest first in Recent.
    order: i64,
    tree: Tree,
    /// It finished, rather than being stopped.
    done: bool,
    /// The repositories its plans run in.
    pub(super) repositories: HashSet<RepositoryId>,
}

impl Built {
    /// Whether it is in `state`. A stack can be in several: a failed plan usually needs the user.
    pub(super) fn is_in(&self, state: StackFilterState) -> bool {
        match state {
            StackFilterState::NeedsYou => self.group == StackGroup::NeedsYou,
            StackFilterState::Running => self.group == StackGroup::Running,
            StackFilterState::NotStarted => self.group == StackGroup::NotStarted,
            StackFilterState::Failed => {
                self.tree.nodes().any(|n| n.state == StackNodeState::Failed)
            }
            StackFilterState::Done => self.done,
        }
    }

    /// Whether its name or one of its plans' titles has `lower`, a lower-case text.
    pub(super) fn mentions(&self, lower: &str) -> bool {
        self.name.to_lowercase().contains(lower)
            || self
                .tree
                .nodes()
                .any(|n| n.title.to_lowercase().contains(lower))
    }

    fn row(&self, selected: Option<StackKey>) -> StackRowView {
        let counts = self.tree.counts();
        let branches = self.tree.roots();
        let mut shape = vec![plural(counts.plans, "plan", "plans")];
        if branches > 1 {
            shape.push(format!("{branches} branches off main"));
        }
        if counts.delegated > 0 {
            shape.push(format!("{} delegated", counts.delegated));
        }
        if self.slots > 0 {
            shape.push(plural(self.slots, "slot", "slots"));
        }
        StackRowView {
            stack_id: self.key.id(),
            name: self.name.clone(),
            group: self.group,
            selected: selected == Some(self.key),
            plans: counts.plans,
            branches,
            delegated: counts.delegated,
            slots: self.slots,
            shape: shape.join(" · "),
            status: self.status.clone(),
            tone: self.tone,
            strip: self.tree.strip(),
            origin_label: self.origin_label.clone(),
        }
    }
}

impl LoopsModel {
    fn loop_item(&self, id: LoopId) -> Option<&LoopItem> {
        self.find_loop(id)
    }

    /// Every loop a chain's entries started.
    fn entry_loops(overview: &LoopsOverview) -> HashSet<LoopId> {
        overview
            .chains
            .iter()
            .flat_map(|c| c.entries.iter().filter_map(|i| i.entry.loop_id))
            .collect()
    }

    /// Whether a delegated loop or chain shows beneath its parent loop rather than as a stack of
    /// its own: its parent is a loop the view knows of.
    fn has_known_parent(&self, parent: Option<LoopId>, entry_loops: &HashSet<LoopId>) -> bool {
        parent.is_some_and(|p| entry_loops.contains(&p) || self.loop_item(p).is_some())
    }

    /// The stacks, each built: every chain not nested under a loop the view knows of, then every
    /// lone loop.
    fn built_stacks(&self) -> Vec<Built> {
        let Some(overview) = &self.overview else {
            return Vec::new();
        };
        let entry_loops = Self::entry_loops(overview);
        let mut out: Vec<Built> = overview
            .chains
            .iter()
            .filter(|c| !self.has_known_parent(c.chain.parent_loop_id, &entry_loops))
            .map(|c| self.built_chain(c, None))
            .collect();
        out.extend(
            self.loops()
                .filter(|i| i.chain_id.is_none() && !entry_loops.contains(&i.looped.id))
                .filter(|i| !self.has_known_parent(i.looped.parent_loop_id, &entry_loops))
                .map(|i| self.built_loop(i)),
        );
        out
    }

    fn built_chain(&self, chain: &ChainDetail, slot: Option<Option<PlanId>>) -> Built {
        let tree = self.chain_tree(chain, slot);
        let progress = chain.progress();
        let state = chain.chain.state;
        let any_queued = chain
            .entries
            .iter()
            .any(|i| i.entry.state == ChainEntryState::Queued);
        let group = if chain.needs_you() {
            StackGroup::NeedsYou
        } else if matches!(state, ChainState::Running | ChainState::Pausing) {
            StackGroup::Running
        } else if state == ChainState::Paused {
            StackGroup::NeedsYou
        } else if progress == TreeProgress::Running && state != ChainState::Idle
            || chain
                .delegated
                .iter()
                .any(|d| d.progress == DelegatedProgress::Running)
        {
            // An idle chain's delegated loop may run again after a restart.
            StackGroup::Running
        } else if progress == TreeProgress::Held || state == ChainState::Stopped && any_queued {
            StackGroup::NeedsYou
        } else if state == ChainState::Idle && (chain.entries.is_empty() || any_queued) {
            StackGroup::NotStarted
        } else {
            StackGroup::Recent
        };
        let (status, tone) = match group {
            StackGroup::NeedsYou => tree.needs_you_note().unwrap_or_else(|| match state {
                ChainState::Paused => ("Paused".to_owned(), Tone::Warning),
                ChainState::Stopped => ("Stopped with plans left".to_owned(), Tone::Warning),
                _ => ("Held".to_owned(), Tone::Warning),
            }),
            StackGroup::Running if state == ChainState::Pausing => {
                (format!("Pausing · {}", tree.activity()), Tone::Warning)
            }
            StackGroup::Running => (tree.activity(), Tone::Active),
            StackGroup::NotStarted if chain.entries.is_empty() => {
                ("No plans yet".to_owned(), Tone::Neutral)
            }
            StackGroup::NotStarted => ("Not started".to_owned(), Tone::Neutral),
            StackGroup::Recent if state == ChainState::Stopped => {
                ("Stopped".to_owned(), Tone::Neutral)
            }
            StackGroup::Recent => ("Done".to_owned(), Tone::Success),
        };
        let recent = group == StackGroup::Recent;
        Built {
            key: StackKey::Chain(chain.chain.id),
            name: chain.chain.name.clone(),
            group,
            status,
            tone,
            origin_label: origin_label(chain.chain.origin),
            slots: self.chain_slots(chain),
            order: if recent {
                -chain.chain.updated_at.0
            } else {
                chain.chain.created_at.0
            },
            tree,
            done: recent && state != ChainState::Stopped,
            repositories: chain
                .entries
                .iter()
                .filter_map(|i| i.repository_id)
                .collect(),
        }
    }

    fn built_loop(&self, item: &LoopItem) -> Built {
        let tree = self.loop_tree(item);
        let looped = &item.looped;
        let unsettled = tree.nodes().skip(1).any(|n| {
            !matches!(
                n.state,
                StackNodeState::Done | StackNodeState::Failed | StackNodeState::Stopped
            )
        });
        let needs = tree.needs_you_note();
        let group = match looped.state {
            LoopState::Paused | LoopState::Failed => StackGroup::NeedsYou,
            _ if needs.is_some() => StackGroup::NeedsYou,
            LoopState::Running | LoopState::Waiting => StackGroup::Running,
            LoopState::Done | LoopState::Stopped if unsettled => StackGroup::Running,
            LoopState::Done | LoopState::Stopped => StackGroup::Recent,
        };
        let row = self.loop_row(item);
        let (status, tone) = match group {
            StackGroup::NeedsYou if looped.state == LoopState::Failed => {
                ("Failed".to_owned(), Tone::Danger)
            }
            StackGroup::NeedsYou => needs.unwrap_or_else(|| (row.status.clone(), row.tone)),
            _ => (row.status.clone(), row.tone),
        };
        let recent = group == StackGroup::Recent;
        let slots = tree
            .nodes()
            .filter(|n| n.state == StackNodeState::Running)
            .count() as u32;
        Built {
            key: StackKey::Loop(looped.id),
            name: item.title.clone(),
            group,
            status,
            tone,
            origin_label: origin_label(looped.origin),
            slots,
            order: if recent {
                -looped.finished_at.unwrap_or(looped.updated_at).0
            } else {
                looped.created_at.0
            },
            tree,
            done: recent && looped.state == LoopState::Done,
            repositories: item.repository_id.into_iter().collect(),
        }
    }

    /// A chain's plans running in a slot now: its entries' loops and the loops it delegated.
    fn chain_slots(&self, chain: &ChainDetail) -> u32 {
        let mut loops: HashSet<LoopId> = chain
            .entries
            .iter()
            .filter_map(|i| i.entry.loop_id)
            .collect();
        for item in &chain.delegated {
            if let DelegatedWork::Loop { loop_id, .. } = item.work {
                loops.insert(loop_id);
            }
        }
        loops
            .into_iter()
            .filter(|id| {
                self.loop_item(*id)
                    .is_some_and(|i| i.looped.state == LoopState::Running)
            })
            .count() as u32
    }

    /// A chain's tree; `slot` is the add slot "+" opened in it, if any.
    fn chain_tree(&self, chain: &ChainDetail, slot: Option<Option<PlanId>>) -> Tree {
        let in_chain: HashSet<PlanId> = chain.entries.iter().map(|i| i.entry.plan_id).collect();
        let held: HashSet<PlanId> = held_entries(&chain.nodes()).into_iter().collect();
        let mut children: HashMap<Option<PlanId>, Vec<&ChainItem>> = HashMap::new();
        for item in &chain.entries {
            let parent = item.entry.parent_plan_id.filter(|p| in_chain.contains(p));
            children.entry(parent).or_default().push(item);
        }
        for list in children.values_mut() {
            list.sort_by_key(|i| (i.entry.position, i.entry.plan_id));
        }
        let can_add = self.online && chain.chain.stop_requested_at.is_none();
        let mut seen = HashSet::new();
        let mut drafts = self.entry_drafts(chain, None, &children, &held, slot, can_add, &mut seen);
        drafts.push(Draft::Slot(StackAddSlotView {
            parent_plan_id: None,
            label: "Add a plan off main".to_owned(),
            open: slot == Some(None),
            enabled: can_add,
        }));
        let mut rows = Vec::new();
        flatten(drafts, 0, &[], &mut rows);
        Tree { rows }
    }

    #[allow(clippy::too_many_arguments)]
    fn entry_drafts(
        &self,
        chain: &ChainDetail,
        parent: Option<PlanId>,
        children: &HashMap<Option<PlanId>, Vec<&ChainItem>>,
        held: &HashSet<PlanId>,
        slot: Option<Option<PlanId>>,
        can_add: bool,
        seen: &mut HashSet<PlanId>,
    ) -> Vec<Draft> {
        let mut out = Vec::new();
        let mut above: Option<&ChainItem> = None;
        for item in children.get(&parent).into_iter().flatten() {
            let plan_id = item.entry.plan_id;
            if !seen.insert(plan_id) {
                continue;
            }
            let mut node = self.entry_node(chain, item, held, can_add);
            if node.can_move {
                node.indent_parent = above.map(|a| a.entry.plan_id.to_string());
                node.can_outdent = parent.is_some();
                node.outdent_parent = parent
                    .and_then(|p| chain.entry(p))
                    .and_then(|p| p.entry.parent_plan_id)
                    .map(|p| p.to_string());
            }
            above = Some(item);
            let mut below: Vec<Draft> = chain
                .delegated
                .iter()
                .filter(|d| d.delegated_by == plan_id)
                .filter_map(|d| self.delegated_draft(d, &item.title))
                .collect();
            below.extend(self.entry_drafts(
                chain,
                Some(plan_id),
                children,
                held,
                slot,
                can_add,
                seen,
            ));
            if slot == Some(Some(plan_id)) {
                below.push(Draft::Slot(StackAddSlotView {
                    parent_plan_id: Some(plan_id.to_string()),
                    label: format!("Stack a plan on {}", quoted(&item.title)),
                    open: true,
                    enabled: can_add,
                }));
            }
            out.push(Draft::Node(Box::new(node), below));
        }
        out
    }

    fn entry_node(
        &self,
        chain: &ChainDetail,
        item: &ChainItem,
        held: &HashSet<PlanId>,
        can_add: bool,
    ) -> StackNodeView {
        let entry = &item.entry;
        let looped = entry.loop_id.and_then(|id| self.loop_item(id));
        let state = match entry.state {
            ChainEntryState::Queued if held.contains(&entry.plan_id) => StackNodeState::Held,
            ChainEntryState::Queued => StackNodeState::Queued,
            ChainEntryState::Running
                if looped.is_some_and(|l| l.looped.state == LoopState::Waiting) =>
            {
                StackNodeState::Waiting
            }
            ChainEntryState::Running => StackNodeState::Running,
            ChainEntryState::Done => StackNodeState::Done,
            ChainEntryState::Failed => StackNodeState::Failed,
            ChainEntryState::Skipped => StackNodeState::Skipped,
        };
        let parent = entry
            .parent_plan_id
            .and_then(|p| chain.entry(p))
            .map(|p| p.title.as_str());
        let status = match state {
            StackNodeState::Queued => format!(
                "{} · {}",
                item.category,
                plural(item.tasks_total, "task", "tasks")
            ),
            StackNodeState::Held => {
                let failed = self.failed_ancestor(chain, entry.plan_id);
                failed.map_or_else(
                    || "Held".to_owned(),
                    |title| format!("Held: {} failed", quoted(title)),
                )
            }
            StackNodeState::Waiting => "Waiting for a slot".to_owned(),
            StackNodeState::Running => format!(
                "Running · task {} of {}",
                task_position(item.tasks_done, item.tasks_total),
                item.tasks_total.max(1)
            ),
            StackNodeState::Done => {
                format!("Done · {} of {} tasks", item.tasks_done, item.tasks_total)
            }
            StackNodeState::Failed => "Failed".to_owned(),
            StackNodeState::Skipped => "Skipped".to_owned(),
            StackNodeState::Paused | StackNodeState::Stopped => "Stopped".to_owned(),
        };
        let relation = match parent {
            None => "from main".to_owned(),
            Some(title) if entry.state == ChainEntryState::Queued => {
                format!("stacks on {}", quoted(title))
            }
            Some(title) => format!("stacked on {}", quoted(title)),
        };
        let queued = entry.state == ChainEntryState::Queued;
        StackNodeView {
            key: entry.plan_id.to_string(),
            kind: StackNodeKind::Plan,
            plan_id: Some(entry.plan_id.to_string()),
            loop_id: entry.loop_id.map(|id| id.to_string()),
            title: item.title.clone(),
            state,
            status,
            tone: state_tone(state),
            progress: (state == StackNodeState::Running)
                .then(|| fraction(item.tasks_done, item.tasks_total)),
            relation,
            failure: entry.failure_reason.clone(),
            pr_label: pr_label(entry.pr_number, entry.pr_url.as_ref()),
            pr_url: self.pr_url(item),
            run_id: entry.run_id.map(|id| id.to_string()),
            open_stack: None,
            can_stack_on: can_add,
            can_move: queued && self.online,
            indent_parent: None,
            can_outdent: false,
            outdent_parent: None,
            can_remove: queued && self.online,
            can_retry: self.online
                && matches!(
                    entry.state,
                    ChainEntryState::Failed | ChainEntryState::Skipped
                ),
            resume: None,
        }
    }

    /// The title of the nearest failed ancestor of `plan_id`, if any.
    fn failed_ancestor<'a>(&self, chain: &'a ChainDetail, plan_id: PlanId) -> Option<&'a str> {
        let mut at = chain.entry(plan_id)?.entry.parent_plan_id;
        for _ in 0..chain.entries.len() {
            let item = chain.entry(at?)?;
            if item.entry.state == ChainEntryState::Failed {
                return Some(&item.title);
            }
            at = item.entry.parent_plan_id;
        }
        None
    }

    /// One delegated item of a chain, with what its loop delegated in turn.
    fn delegated_draft(&self, item: &DelegatedItem, by: &str) -> Option<Draft> {
        match item.work {
            DelegatedWork::Loop { loop_id, plan_id } => {
                let mut seen = HashSet::new();
                match self.loop_item(loop_id) {
                    Some(looped) => Some(self.loop_draft(looped, Some(by), &mut seen)),
                    None => {
                        let state = delegated_state(item.progress);
                        Some(Draft::Node(
                            Box::new(StackNodeView {
                                key: format!("loop:{loop_id}"),
                                kind: StackNodeKind::Delegated,
                                plan_id: Some(plan_id.to_string()),
                                loop_id: Some(loop_id.to_string()),
                                title: item.title.clone(),
                                state,
                                status: match state {
                                    StackNodeState::Paused => "Proposed".to_owned(),
                                    StackNodeState::Running => "Running".to_owned(),
                                    StackNodeState::Done => "Done".to_owned(),
                                    _ => "Failed".to_owned(),
                                },
                                tone: state_tone(state),
                                progress: None,
                                relation: format!("delegated by {}", quoted(by)),
                                failure: item.failure_reason.clone(),
                                pr_label: None,
                                pr_url: None,
                                run_id: None,
                                open_stack: None,
                                can_stack_on: false,
                                can_move: false,
                                indent_parent: None,
                                can_outdent: false,
                                outdent_parent: None,
                                can_remove: false,
                                can_retry: false,
                                resume: None,
                            }),
                            Vec::new(),
                        ))
                    }
                }
            }
            DelegatedWork::Chain { chain_id } => {
                let detail = self.chain(chain_id);
                Some(self.chain_node_draft(chain_id, detail, &item.title, item.progress, by))
            }
        }
    }

    /// A delegated chain as one node, which opens as its own stack.
    fn chain_node_draft(
        &self,
        chain_id: ChainId,
        detail: Option<&ChainDetail>,
        title: &str,
        progress: DelegatedProgress,
        by: &str,
    ) -> Draft {
        let state = delegated_state(progress);
        let status = detail.map_or_else(
            || match state {
                StackNodeState::Paused => "Proposed".to_owned(),
                _ => "Delegated stack".to_owned(),
            },
            chain_summary,
        );
        Draft::Node(
            Box::new(StackNodeView {
                key: format!("chain:{chain_id}"),
                kind: StackNodeKind::Delegated,
                plan_id: None,
                loop_id: None,
                title: title.to_owned(),
                state,
                status,
                tone: state_tone(state),
                progress: None,
                relation: format!("delegated by {}", quoted(by)),
                failure: None,
                pr_label: None,
                pr_url: None,
                run_id: None,
                open_stack: Some(StackKey::Chain(chain_id).id()),
                can_stack_on: false,
                can_move: false,
                indent_parent: None,
                can_outdent: false,
                outdent_parent: None,
                can_remove: false,
                can_retry: false,
                resume: None,
            }),
            Vec::new(),
        )
    }

    /// A loop as a node (a lone loop's root when `by` is `None`, else delegated by `by`), with
    /// the loops and chains it delegated beneath it.
    fn loop_draft(&self, item: &LoopItem, by: Option<&str>, seen: &mut HashSet<LoopId>) -> Draft {
        let looped = &item.looped;
        seen.insert(looped.id);
        let row = self.loop_row(item);
        let state = loop_node_state(looped.state);
        let mut below = Vec::new();
        if let Some(overview) = &self.overview {
            for chain in overview
                .chains
                .iter()
                .filter(|c| c.chain.parent_loop_id == Some(looped.id))
            {
                below.push(
                    self.chain_node_draft(
                        chain.chain.id,
                        Some(chain),
                        &chain.chain.name,
                        DelegatedProgress::of_chain(
                            chain.chain.state,
                            chain
                                .entries
                                .iter()
                                .any(|i| i.entry.state == ChainEntryState::Failed),
                            chain
                                .entries
                                .iter()
                                .any(|i| i.entry.state == ChainEntryState::Queued),
                        ),
                        &item.title,
                    ),
                );
            }
        }
        let children: Vec<&LoopItem> = self
            .loops()
            .filter(|i| i.looped.parent_loop_id == Some(looped.id) && i.chain_id.is_none())
            .filter(|i| !seen.contains(&i.looped.id))
            .collect();
        let mut loops = Vec::new();
        for child in children {
            if !seen.contains(&child.looped.id) {
                loops.push(self.loop_draft(child, Some(&item.title), seen));
            }
        }
        // Delegated loops first, then delegated chains, each oldest first.
        loops.append(&mut below);
        let below = loops;
        let status = if looped.state == LoopState::Paused && by.is_some() {
            "Proposed".to_owned()
        } else {
            row.status.clone()
        };
        Draft::Node(
            Box::new(StackNodeView {
                key: format!("loop:{}", looped.id),
                kind: if by.is_some() {
                    StackNodeKind::Delegated
                } else {
                    StackNodeKind::Plan
                },
                plan_id: Some(looped.plan_id.to_string()),
                loop_id: Some(looped.id.to_string()),
                title: item.title.clone(),
                state,
                status,
                tone: row.tone,
                progress: row.progress,
                relation: by.map_or_else(
                    || "from main".to_owned(),
                    |by| format!("delegated by {}", quoted(by)),
                ),
                failure: row.failure.clone(),
                pr_label: None,
                pr_url: None,
                run_id: row.run_id.clone(),
                open_stack: None,
                can_stack_on: false,
                can_move: false,
                indent_parent: None,
                can_outdent: false,
                outdent_parent: None,
                can_remove: false,
                can_retry: false,
                resume: row.resume,
            }),
            below,
        )
    }

    /// A lone loop's tree: the loop, and what it delegated beneath it.
    fn loop_tree(&self, item: &LoopItem) -> Tree {
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        flatten(
            vec![self.loop_draft(item, None, &mut seen)],
            0,
            &[],
            &mut rows,
        );
        Tree { rows }
    }

    // ----- selection -----

    /// The stacks the list shows, in group order, folded Recent rows included.
    fn stack_order(built: &mut [Built]) {
        built.sort_by_key(|b| (StackGroup::ALL.iter().position(|g| *g == b.group), b.order));
    }

    /// Recent's rows are hidden. A filter opens it: what matches must show.
    fn recent_folded(&self) -> bool {
        !self.recent_open && !self.filter.active()
    }

    /// The stack is still one the view knows of.
    pub(crate) fn stack_exists(&self, key: StackKey) -> bool {
        match key {
            StackKey::Chain(id) => self.chain(id).is_some(),
            StackKey::Loop(id) => self.loop_item(id).is_some(),
        }
    }

    /// The stack's name, for the detail route's title.
    pub(crate) fn stack_title(&self, key: StackKey) -> Option<String> {
        match key {
            StackKey::Chain(id) => self.chain(id).map(|c| c.chain.name.clone()),
            StackKey::Loop(id) => self.loop_item(id).map(|item| item.title.clone()),
        }
    }

    /// The group of the stack `key` lists under, and whether one of its plans failed; `None` for
    /// a stack the list does not show (unknown, gone, or a delegated chain under its loop).
    pub(crate) fn stack_state(&self, key: StackKey) -> Option<(StackGroup, bool)> {
        self.built_stacks()
            .into_iter()
            .find(|b| b.key == key)
            .map(|b| (b.group, b.is_in(StackFilterState::Failed)))
    }

    /// The detail route came on top, showing `key`.
    pub(crate) fn show_stack(&mut self, key: StackKey) {
        if self.open_stack != Some(key) {
            self.add_slot = None;
        }
        self.open_stack = Some(key);
    }

    /// The stack `delta` rows from `from` in the list, or `None` at its ends and for a stack the
    /// list never shows (a delegated chain). What the list hides is skipped: rows its filters
    /// leave out and, except from one of them, a folded Recent's.
    pub(crate) fn step_stack(&self, from: StackKey, delta: i32) -> Option<StackKey> {
        let mut built = self.built_stacks();
        Self::stack_order(&mut built);
        let shown_from = built.iter().find(|b| b.key == from)?;
        let skip_recent = self.recent_folded() && shown_from.group != StackGroup::Recent;
        built.retain(|b| {
            b.key == from || self.filter_shows(b) && !(skip_recent && b.group == StackGroup::Recent)
        });
        let at = built.iter().position(|b| b.key == from)?;
        let next = usize::try_from(i64::try_from(at).ok()? + i64::from(delta)).ok()?;
        built.get(next).map(|b| b.key)
    }

    pub(super) fn open_add_slot(&mut self, stack_id: &str, parent: Option<&str>) -> Vec<Effect> {
        let Some(StackKey::Chain(chain_id)) = StackKey::parse(stack_id) else {
            return Vec::new();
        };
        let Some(chain) = self.chain(chain_id) else {
            return Vec::new();
        };
        let parent = match parent {
            None => None,
            Some(text) => match id::<PlanId>(text).filter(|p| chain.entry(*p).is_some()) {
                Some(p) => Some(p),
                None => return Vec::new(),
            },
        };
        self.add_slot = Some((chain_id, parent));
        Vec::new()
    }

    pub(crate) fn close_add_slot(&mut self) -> Vec<Effect> {
        self.add_slot = None;
        Vec::new()
    }

    /// What an action button sends, routed to the chain's or the loop's own input.
    pub(super) fn stack_action(&mut self, stack_id: &str, action: StackAction) -> Vec<Effect> {
        use super::LoopsInput as In;
        if action == StackAction::Restart {
            return self.restart_stack(stack_id);
        }
        let input = match (StackKey::parse(stack_id), action) {
            (Some(StackKey::Chain(id)), StackAction::Start) => In::Chain {
                chain_id: id.to_string(),
                input: ChainInput::Start,
            },
            (Some(StackKey::Chain(id)), StackAction::Pause) => In::Chain {
                chain_id: id.to_string(),
                input: ChainInput::Pause,
            },
            (Some(StackKey::Chain(id)), StackAction::Stop) => In::RequestStopChain {
                chain_id: id.to_string(),
            },
            (Some(StackKey::Chain(id)), StackAction::ClearFinished) => In::Chain {
                chain_id: id.to_string(),
                input: ChainInput::ClearFinished,
            },
            (Some(StackKey::Chain(id)), StackAction::Delete) => In::DeleteChain {
                chain_id: id.to_string(),
            },
            (Some(StackKey::Loop(id)), StackAction::Start) => In::ResumeLoop {
                loop_id: id.to_string(),
            },
            (Some(StackKey::Loop(id)), StackAction::Stop) => In::RequestStopLoop {
                loop_id: id.to_string(),
            },
            (Some(StackKey::Loop(id)), StackAction::Delete) => In::DeleteLoop {
                loop_id: id.to_string(),
            },
            _ => return Vec::new(),
        };
        self.input(input)
    }

    /// What Restart would start again in `key`'s stack, delegated chains included.
    fn restart_targets(&self, key: StackKey) -> StackRestart {
        let mut out = StackRestart::default();
        self.collect_restart(key, &mut out, &mut HashSet::new());
        out
    }

    fn collect_restart(&self, key: StackKey, out: &mut StackRestart, seen: &mut HashSet<StackKey>) {
        if !seen.insert(key) {
            return;
        }
        let tree = match key {
            StackKey::Chain(id) => self.chain(id).map(|c| self.chain_tree(c, None)),
            StackKey::Loop(id) => self.loop_item(id).map(|i| self.loop_tree(i)),
        };
        let Some(tree) = tree else {
            return;
        };
        let mut retry = Vec::new();
        for node in tree.nodes() {
            if let Some(nested) = node.open_stack.as_deref().and_then(StackKey::parse) {
                self.collect_restart(nested, out, seen);
                continue;
            }
            if !matches!(node.state, StackNodeState::Failed | StackNodeState::Stopped) {
                continue;
            }
            let plan = node.plan_id.as_deref().and_then(id::<PlanId>);
            if node.kind == StackNodeKind::Plan && matches!(key, StackKey::Chain(_)) {
                retry.extend(plan);
            } else if let Some(loop_id) = node.loop_id.as_deref().and_then(id::<LoopId>) {
                // A delegated plan a newer loop has taken up since is not run twice.
                let superseded = node.kind == StackNodeKind::Delegated
                    && self
                        .loops()
                        .any(|i| Some(i.looped.plan_id) == plan && i.looped.id > loop_id);
                if !superseded && !out.loops.contains(&loop_id) {
                    out.loops.push(loop_id);
                }
            }
        }
        if let StackKey::Chain(id) = key
            && let Some(chain) = self.chain(id)
            && (!retry.is_empty()
                || chain.chain.state == ChainState::Stopped && chain.next_queued().is_some())
        {
            out.chains.push((id, retry));
        }
    }

    /// Why a stack cannot restart now. A plan held elsewhere is the daemon's to refuse: its
    /// reason shows as a toast.
    fn restart_block(&self, key: StackKey) -> Option<String> {
        self.offline().or_else(|| {
            if self.writing > 0 {
                return Some("Saving…".to_owned());
            }
            let StackKey::Chain(id) = key else {
                return None;
            };
            self.chain(id)?
                .chain
                .stop_requested_at
                .map(|_| "The stack is still stopping. Try again in a moment.".to_owned())
        })
    }

    fn restart_stack(&mut self, stack_id: &str) -> Vec<Effect> {
        let Some(key) = StackKey::parse(stack_id) else {
            return Vec::new();
        };
        let targets = self.restart_targets(key);
        if targets.is_empty() || self.restart_block(key).is_some() {
            return Vec::new();
        }
        self.write(LoopsWrite::Restart(targets))
    }

    /// The Restart button, when the stack has something to start again.
    fn restart_action(
        &self,
        key: StackKey,
        targets: &StackRestart,
        label: &str,
    ) -> Option<StackActionView> {
        if targets.is_empty() {
            return None;
        }
        let reason = self.restart_block(key);
        Some(StackActionView {
            action: StackAction::Restart,
            label: label.to_owned(),
            enabled: reason.is_none(),
            reason,
        })
    }

    // ----- the view -----

    /// The main list's groups, its filters and the open stack.
    pub(super) fn stacks_view(
        &self,
    ) -> (Vec<StackGroupView>, LoopsFilterView, Option<StackPanelView>) {
        let mut built = self.built_stacks();
        Self::stack_order(&mut built);
        let open = self.open_stack;
        let groups = StackGroup::ALL
            .iter()
            .filter_map(|group| {
                let rows: Vec<StackRowView> = built
                    .iter()
                    .filter(|b| b.group == *group && self.filter_shows(b))
                    .map(|b| b.row(open))
                    .collect();
                (!rows.is_empty()).then(|| StackGroupView {
                    group: *group,
                    label: group.label().to_owned(),
                    count: rows.len() as u32,
                    folded: *group == StackGroup::Recent && self.recent_folded(),
                    rows,
                })
            })
            .collect();
        let panel = open.and_then(|key| self.panel(key, &built));
        (groups, self.filter_view(&built), panel)
    }

    fn panel(&self, key: StackKey, built: &[Built]) -> Option<StackPanelView> {
        let built_here;
        let b = match built.iter().find(|b| b.key == key) {
            Some(b) => b,
            None => {
                // A delegated chain opened from its node: build it on its own.
                built_here = match key {
                    StackKey::Chain(id) => self.built_chain(self.chain(id)?, None),
                    StackKey::Loop(id) => self.built_loop(self.loop_item(id)?),
                };
                &built_here
            }
        };
        match key {
            StackKey::Chain(id) => {
                let chain = self.chain(id)?;
                let slot = self
                    .add_slot
                    .filter(|(at, _)| *at == id)
                    .map(|(_, parent)| parent)
                    .filter(|parent| parent.is_none_or(|p| chain.entry(p).is_some()));
                let tree = self.chain_tree(chain, slot);
                Some(self.chain_panel_view(chain, b, tree))
            }
            StackKey::Loop(id) => {
                let item = self.loop_item(id)?;
                Some(self.loop_panel_view(item, b))
            }
        }
    }

    fn pill(b: &Built, state: Option<ChainState>) -> (String, Tone) {
        match b.group {
            StackGroup::NeedsYou => ("Needs you".to_owned(), b.tone),
            StackGroup::Running if state == Some(ChainState::Pausing) => {
                ("Pausing".to_owned(), Tone::Warning)
            }
            StackGroup::Running => ("Running".to_owned(), Tone::Active),
            StackGroup::NotStarted => ("Not started".to_owned(), Tone::Neutral),
            StackGroup::Recent => (b.status.clone(), b.tone),
        }
    }

    fn chain_panel_view(&self, chain: &ChainDetail, b: &Built, tree: Tree) -> StackPanelView {
        let (status_label, tone) = Self::pill(b, Some(chain.chain.state));
        let settings = &chain.chain.settings;
        let mut rules = vec![if settings.stack {
            "A plan starts on its parent's branch once its parent is done.".to_owned()
        } else {
            "A plan starts from main once its parent is done.".to_owned()
        }];
        rules.push("Plans off main start at once, as slots allow.".to_owned());
        rules.push(match settings.on_failure {
            OnFailure::Skip => "A failed plan holds only the plans beneath it.".to_owned(),
            OnFailure::Stop => "A failed plan stops the whole stack.".to_owned(),
        });
        if !chain.delegated.is_empty() {
            rules.push(
                "Delegated plans run alongside their delegator; the stack runs until they settle."
                    .to_owned(),
            );
        }
        let working = chain.chain.state.is_active();
        let start_label = match chain.chain.state {
            ChainState::Pausing => "Keep going",
            ChainState::Paused | ChainState::Stopped => "Resume stack",
            _ => "Start stack",
        };
        let pause_block = self.offline().or_else(|| match chain.chain.state {
            ChainState::Running => None,
            ChainState::Pausing => {
                Some("The stack will pause once its running plans finish.".to_owned())
            }
            _ => Some("The stack isn't running.".to_owned()),
        });
        let action = |action, label: &str, reason: Option<String>| StackActionView {
            action,
            label: label.to_owned(),
            enabled: reason.is_none(),
            reason,
        };
        let clear_block = self.offline().or_else(|| {
            if working {
                Some("The stack is running.".to_owned())
            } else if !chain.entries.iter().any(|i| i.entry.state.is_finished()) {
                Some("No plan has finished.".to_owned())
            } else {
                None
            }
        });
        let delete_block = self.offline().or_else(|| {
            chain
                .running()
                .map(|_| "A plan of the stack is running.".to_owned())
        });
        let restart = self.restart_targets(b.key);
        let mut actions: Vec<StackActionView> = self
            .restart_action(
                b.key,
                &restart,
                if working {
                    "Restart failed plans"
                } else {
                    "Restart stack"
                },
            )
            .into_iter()
            .collect();
        // With no failed plan to queue again, restarting a stopped stack is all Start would do.
        let only_starts = chain.chain.state == ChainState::Stopped
            && restart
                .chains
                .iter()
                .any(|(id, retry)| *id == chain.chain.id && retry.is_empty());
        if !only_starts {
            actions.push(action(
                StackAction::Start,
                start_label,
                self.chain_start_block(chain)
                    .map(|r| r.replace("chain", "stack")),
            ));
        }
        actions.extend([
            action(
                StackAction::Pause,
                "Pause after the running plans",
                pause_block,
            ),
            action(
                StackAction::Stop,
                "Stop stack",
                self.chain_stop_block(chain)
                    .map(|r| r.replace("chain", "stack")),
            ),
            action(StackAction::ClearFinished, "Clear finished", clear_block),
            action(StackAction::Delete, "Delete stack", delete_block),
        ]);
        StackPanelView {
            stack_id: b.key.id(),
            chain_id: Some(chain.chain.id.to_string()),
            name: chain.chain.name.clone(),
            group: b.group,
            status_label,
            tone,
            status: b.status.clone(),
            origin_label: b.origin_label.clone(),
            counts: tree.counts(),
            base_label: "main".to_owned(),
            key_hints: Self::panel_key_hints(&tree.rows),
            rows: tree.rows,
            rules,
            settings: Some(self.settings_view(chain)),
            actions,
        }
    }

    fn loop_panel_view(&self, item: &LoopItem, b: &Built) -> StackPanelView {
        let (status_label, tone) = Self::pill(b, None);
        let row = self.loop_row(item);
        let finished = matches!(item.looped.state, LoopState::Failed | LoopState::Stopped);
        let mut actions: Vec<StackActionView> = self
            .restart_action(
                b.key,
                &self.restart_targets(b.key),
                if finished {
                    "Restart"
                } else {
                    "Restart failed plans"
                },
            )
            .into_iter()
            .collect();
        // A failed or stopped loop's Start is the Restart above.
        if let Some(resume) = row.resume.as_ref().filter(|_| !finished) {
            actions.push(StackActionView {
                action: StackAction::Start,
                label: resume.label.clone(),
                enabled: resume.enabled,
                reason: resume.reason.clone(),
            });
        }
        if item.looped.state.is_active() {
            actions.push(StackActionView {
                action: StackAction::Stop,
                label: "Stop".to_owned(),
                enabled: row.stop.enabled,
                reason: row.stop.reason.clone(),
            });
        }
        actions.push(StackActionView {
            action: StackAction::Delete,
            label: "Delete".to_owned(),
            enabled: row.can_delete,
            reason: (!row.can_delete).then(|| {
                self.offline()
                    .unwrap_or_else(|| "The loop is running.".to_owned())
            }),
        });
        let mut rules = vec!["A single plan, worked to a pull request.".to_owned()];
        if b.tree.rows.len() > 1 {
            rules.push("Delegated plans run alongside it; it runs until they settle.".to_owned());
        }
        StackPanelView {
            stack_id: b.key.id(),
            chain_id: None,
            name: item.title.clone(),
            group: b.group,
            status_label,
            tone,
            status: b.status.clone(),
            origin_label: b.origin_label.clone(),
            counts: b.tree.counts(),
            base_label: "main".to_owned(),
            key_hints: Self::panel_key_hints(&b.tree.rows),
            rows: b.tree.rows.clone(),
            rules,
            settings: None,
            actions,
        }
    }

    /// The key hints under the list.
    pub(super) fn stack_key_hints(&self, has_rows: bool) -> Vec<ProjectKeyHintView> {
        let mut hints = Vec::new();
        if has_rows {
            hints.push(ProjectKeyHintView::new("J K", "move"));
            hints.push(ProjectKeyHintView::new("\u{21b5}", "open"));
        }
        hints.push(ProjectKeyHintView::new("N", "new stack"));
        hints.push(ProjectKeyHintView::new("/", "filter"));
        hints
    }

    /// The key hints under the detail route: the ones its tree has a use for.
    fn panel_key_hints(rows: &[StackTreeRowView]) -> Vec<ProjectKeyHintView> {
        let any = |test: fn(&StackNodeView) -> bool| {
            rows.iter().any(|row| match &row.item {
                StackTreeItemView::Node(node) => test(node),
                StackTreeItemView::AddSlot(_) => false,
            })
        };
        let mut hints = vec![ProjectKeyHintView::new("J K", "next, previous stack")];
        if any(|n| n.can_move) {
            hints.push(ProjectKeyHintView::new(
                "Alt+\u{2190} \u{2192}",
                "move a plan",
            ));
        }
        if any(|n| n.can_remove) {
            hints.push(ProjectKeyHintView::new("Del", "remove"));
        }
        if any(|n| n.can_stack_on) {
            hints.push(ProjectKeyHintView::new("+", "stack a plan on it"));
        }
        hints.push(ProjectKeyHintView::new("Esc", "back"));
        hints
    }
}

#[cfg(test)]
mod tests;
