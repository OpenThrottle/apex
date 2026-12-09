use ot_client::domain::{
    Chain, ChainEntry, ChainSettings, Loop, LoopOrigin, LoopSettings, UnixMillis, WorkStatus,
};

use super::super::{Event, LoopsInput, LoopsView};
use super::*;

fn entry(
    chain_id: ChainId,
    title: &str,
    state: ChainEntryState,
    parent: Option<PlanId>,
) -> ChainItem {
    ChainItem {
        entry: ChainEntry {
            chain_id,
            plan_id: PlanId::new_v7(),
            parent_plan_id: parent,
            loop_id: None,
            position: 1,
            state,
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
        },
        title: title.to_owned(),
        category: "feature".to_owned(),
        plan_status: WorkStatus::Pending,
        tasks_done: 1,
        tasks_total: 4,
        repository_id: None,
        run_status: None,
        stacks_on: parent,
    }
}

/// A chain built entry by entry: `add` takes a title, a state and the index of its parent among
/// the entries added so far.
struct Build {
    chain: ChainDetail,
}

impl Build {
    fn new(name: &str, state: ChainState, created: i64) -> Self {
        Self {
            chain: ChainDetail {
                chain: Chain {
                    id: ChainId::new_v7(),
                    name: name.to_owned(),
                    state,
                    settings: ChainSettings {
                        on_failure: OnFailure::Skip,
                        ..ChainSettings::default()
                    },
                    origin: LoopOrigin::User,
                    parent_loop_id: None,
                    access_cap: None,
                    stop_requested_at: None,
                    created_at: UnixMillis(created),
                    updated_at: UnixMillis(created),
                },
                entries: Vec::new(),
                delegated: Vec::new(),
            },
        }
    }

    fn add(mut self, title: &str, state: ChainEntryState, parent: Option<usize>) -> Self {
        let parent = parent.map(|i| self.chain.entries[i].entry.plan_id);
        let mut item = entry(self.chain.chain.id, title, state, parent);
        item.entry.position = self.chain.entries.len() as i64;
        self.chain.entries.push(item);
        self
    }

    /// A delegated loop under entry `by`, running.
    fn delegate(mut self, title: &str, by: usize, progress: DelegatedProgress) -> Self {
        self.chain.delegated.push(DelegatedItem {
            delegated_by: self.chain.entries[by].entry.plan_id,
            parent_loop_id: LoopId::new_v7(),
            work: DelegatedWork::Loop {
                loop_id: LoopId::new_v7(),
                plan_id: PlanId::new_v7(),
            },
            title: title.to_owned(),
            progress,
            failure_reason: None,
        });
        self
    }

    fn done(self) -> ChainDetail {
        self.chain
    }
}

fn lone(title: &str, state: LoopState) -> LoopItem {
    LoopItem {
        looped: Loop {
            id: LoopId::new_v7(),
            plan_id: PlanId::new_v7(),
            state,
            settings: LoopSettings::default(),
            origin: LoopOrigin::User,
            parent_loop_id: None,
            depth: 0,
            access_cap: None,
            failure_reason: None,
            created_at: UnixMillis(100),
            updated_at: UnixMillis(100),
            started_at: None,
            finished_at: None,
        },
        title: title.to_owned(),
        tasks_done: 1,
        tasks_total: 4,
        attempts: 1,
        run_id: None,
        run_status: None,
        chain_id: None,
    }
}

fn model(chains: Vec<ChainDetail>, loops: Vec<LoopItem>) -> LoopsModel {
    let mut overview = LoopsOverview {
        max_concurrent: 3,
        chains,
        ..LoopsOverview::default()
    };
    for item in loops {
        match item.looped.state {
            LoopState::Running | LoopState::Waiting => overview.active.push(item),
            LoopState::Paused => overview.paused.push(item),
            _ => overview.recent.push(item),
        }
    }
    let mut model = LoopsModel::default();
    model.set_online(true);
    model.update(Event::Refresh);
    model.update(Event::Loaded {
        generation: 1,
        overview,
    });
    model
}

fn group_names(view: &LoopsView) -> Vec<(StackGroup, Vec<String>)> {
    view.groups
        .iter()
        .map(|g| (g.group, g.rows.iter().map(|r| r.name.clone()).collect()))
        .collect()
}

fn nodes(panel: &StackPanelView) -> Vec<(&str, u32, bool, Vec<bool>, bool)> {
    panel
        .rows
        .iter()
        .map(|row| {
            let name = match &row.item {
                StackTreeItemView::Node(node) => node.title.as_str(),
                StackTreeItemView::AddSlot(_) => "+",
            };
            (
                name,
                row.depth,
                row.last,
                row.rails.clone(),
                row.has_children,
            )
        })
        .collect()
}

fn input(model: &mut LoopsModel, input: LoopsInput) {
    model.update(Event::Input(input));
}

#[test]
fn stacks_group_by_what_the_user_must_do() {
    let failing = Build::new("Failing", ChainState::Running, 1)
        .add("Auth", ChainEntryState::Failed, None)
        .add("Sessions", ChainEntryState::Queued, Some(0))
        .add("Billing", ChainEntryState::Running, None)
        .done();
    let running = Build::new("Busy", ChainState::Running, 2)
        .add("Search", ChainEntryState::Running, None)
        .done();
    let fresh = Build::new("Fresh", ChainState::Idle, 3)
        .add("Docs", ChainEntryState::Queued, None)
        .done();
    let finished = Build::new("Finished", ChainState::Idle, 4)
        .add("Old", ChainEntryState::Done, None)
        .done();
    let m = model(
        vec![finished, fresh, running, failing],
        vec![lone("Lone", LoopState::Running)],
    );
    let view = m.view();
    assert_eq!(
        group_names(&view),
        [
            (StackGroup::NeedsYou, vec!["Failing".to_owned()]),
            (
                StackGroup::Running,
                vec!["Busy".to_owned(), "Lone".to_owned()]
            ),
            (StackGroup::NotStarted, vec!["Fresh".to_owned()]),
            (StackGroup::Recent, vec!["Finished".to_owned()]),
        ]
    );
    let needs = &view.groups[0];
    assert_eq!(needs.label, "Needs you");
    assert_eq!(needs.rows[0].status, "“Auth” failed · 1 plan held");
    assert_eq!(needs.rows[0].tone, Tone::Danger);
    assert!(view.groups[3].folded, "Recent starts folded");
    assert!(!view.groups[1].folded);
}

#[test]
fn a_failed_delegated_plan_puts_a_running_stack_under_needs_you() {
    let chain = Build::new("Delegating", ChainState::Running, 1)
        .add("Parent", ChainEntryState::Running, None)
        .delegate("Helper", 0, DelegatedProgress::Failed)
        .done();
    let view = model(vec![chain], Vec::new()).view();
    assert_eq!(view.groups[0].group, StackGroup::NeedsYou);
    assert_eq!(view.groups[0].rows[0].status, "Delegated “Helper” failed");
}

#[test]
fn the_tree_flattens_with_connector_flags() {
    // A ─┬ B ── X (delegated by B)
    //    └ C
    // D
    // + (off main)
    let chain = Build::new("Tree", ChainState::Running, 1)
        .add("A", ChainEntryState::Done, None)
        .add("B", ChainEntryState::Running, Some(0))
        .add("C", ChainEntryState::Queued, Some(0))
        .add("D", ChainEntryState::Running, None)
        .delegate("X", 1, DelegatedProgress::Running)
        .done();
    let view = model(vec![chain], Vec::new()).view();
    let panel = view.panel.expect("the only stack is open");
    assert_eq!(
        nodes(&panel),
        [
            ("A", 0, false, vec![], true),
            ("B", 1, false, vec![true], true),
            ("X", 2, true, vec![true, true], false),
            ("C", 1, true, vec![true], false),
            ("D", 0, false, vec![], false),
            ("+", 0, true, vec![], false),
        ]
    );
    let StackTreeItemView::Node(x) = &panel.rows[2].item else {
        panic!("a node");
    };
    assert_eq!(x.kind, StackNodeKind::Delegated);
    assert_eq!(x.relation, "delegated by “B”");
    let StackTreeItemView::Node(c) = &panel.rows[3].item else {
        panic!("a node");
    };
    assert_eq!(c.relation, "stacks on “A”");
    assert!(c.can_move && c.can_remove && c.can_stack_on);
    let StackTreeItemView::AddSlot(slot) = &panel.rows[5].item else {
        panic!("the slot off main");
    };
    assert_eq!(slot.parent_plan_id, None);
    assert!(!slot.open && slot.enabled);
}

#[test]
fn plus_opens_a_slot_after_the_plans_children_at_their_indent() {
    let chain = Build::new("Tree", ChainState::Idle, 1)
        .add("A", ChainEntryState::Queued, None)
        .add("B", ChainEntryState::Queued, Some(0))
        .add("D", ChainEntryState::Queued, None)
        .done();
    let a = chain.entries[0].entry.plan_id.to_string();
    let stack_id = format!("chain:{}", chain.chain.id);
    let mut m = model(vec![chain], Vec::new());
    input(
        &mut m,
        LoopsInput::OpenAddSlot {
            stack_id,
            parent_plan_id: Some(a.clone()),
        },
    );
    let view = m.view();
    assert!(view.panel_chosen);
    let panel = view.panel.expect("open");
    assert_eq!(
        nodes(&panel),
        [
            ("A", 0, false, vec![], true),
            ("B", 1, false, vec![true], false),
            ("+", 1, true, vec![true], false),
            ("D", 0, false, vec![], false),
            ("+", 0, true, vec![], false),
        ]
    );
    let StackTreeItemView::AddSlot(slot) = &panel.rows[2].item else {
        panic!("the open slot");
    };
    assert_eq!(slot.parent_plan_id.as_deref(), Some(a.as_str()));
    assert_eq!(slot.label, "Stack a plan on “A”");
    assert!(slot.open);

    input(&mut m, LoopsInput::CloseAddSlot);
    assert_eq!(m.view().panel.expect("open").rows.len(), 4);
}

#[test]
fn a_held_plan_says_which_failure_holds_it() {
    let chain = Build::new("Held", ChainState::Running, 1)
        .add("Auth", ChainEntryState::Failed, None)
        .add("Sessions", ChainEntryState::Queued, Some(0))
        .add("Tokens", ChainEntryState::Queued, Some(1))
        .add("Billing", ChainEntryState::Running, None)
        .done();
    let panel = model(vec![chain], Vec::new()).view().panel.expect("open");
    let states: Vec<(StackNodeState, String)> = panel
        .rows
        .iter()
        .filter_map(|r| match &r.item {
            StackTreeItemView::Node(n) => Some((n.state, n.status.clone())),
            StackTreeItemView::AddSlot(_) => None,
        })
        .collect();
    assert_eq!(states[0], (StackNodeState::Failed, "Failed".to_owned()));
    assert_eq!(
        states[1],
        (StackNodeState::Held, "Held: “Auth” failed".to_owned())
    );
    assert_eq!(
        states[2],
        (StackNodeState::Held, "Held: “Auth” failed".to_owned())
    );
    assert_eq!(states[3].0, StackNodeState::Running);
    assert!(
        panel
            .rules
            .contains(&"A failed plan holds only the plans beneath it.".to_owned())
    );
}

#[test]
fn counts_and_shape_summarise_the_tree() {
    let chain = Build::new("Counted", ChainState::Running, 1)
        .add("A", ChainEntryState::Done, None)
        .add("B", ChainEntryState::Running, Some(0))
        .add("C", ChainEntryState::Queued, Some(1))
        .add("D", ChainEntryState::Running, None)
        .delegate("X", 1, DelegatedProgress::Running)
        .done();
    let view = model(vec![chain], Vec::new()).view();
    let panel = view.panel.expect("open");
    let counts = &panel.counts;
    assert_eq!(
        (
            counts.plans,
            counts.delegated,
            counts.running,
            counts.queued,
            counts.done
        ),
        (4, 1, 3, 1, 1)
    );
    assert_eq!(
        counts.label,
        "4 plans · 1 delegated · 3 running · 1 queued · 1 done"
    );
    let row = &view.groups[0].rows[0];
    assert_eq!((row.plans, row.branches, row.delegated), (4, 2, 1));
    // No loop of it is in a slot in this overview.
    assert_eq!(row.shape, "4 plans · 2 branches off main · 1 delegated");
    assert_eq!(row.status, "3 running · 1 queued");
    assert_eq!(
        row.strip,
        [
            StackNodeState::Done,
            StackNodeState::Running,
            StackNodeState::Running,
            StackNodeState::Queued,
            StackNodeState::Running,
        ]
    );
}

#[test]
fn a_lone_loop_is_a_stack_of_one() {
    let view = model(Vec::new(), vec![lone("Solo", LoopState::Running)]).view();
    let row = &view.groups[0].rows[0];
    assert_eq!(row.shape, "1 plan · 1 slot");
    assert!(row.stack_id.starts_with("loop:"));
    let panel = view.panel.expect("open");
    assert_eq!(panel.chain_id, None);
    assert_eq!(panel.rows.len(), 1, "a lone loop has no add slot");
    assert!(panel.actions.iter().any(|a| a.action == StackAction::Stop));
}

#[test]
fn the_first_stack_that_needs_you_opens_by_default() {
    let running = Build::new("Busy", ChainState::Running, 1)
        .add("Search", ChainEntryState::Running, None)
        .done();
    let failing = Build::new("Failing", ChainState::Running, 2)
        .add("Auth", ChainEntryState::Failed, None)
        .done();
    let busy_id = format!("chain:{}", running.chain.id);
    let mut m = model(vec![running, failing], Vec::new());
    let view = m.view();
    assert_eq!(
        view.panel.as_ref().map(|p| p.name.as_str()),
        Some("Failing")
    );
    assert!(!view.panel_chosen);
    assert!(view.groups[0].rows[0].selected);

    input(&mut m, LoopsInput::SelectStack { stack_id: busy_id });
    let view = m.view();
    assert_eq!(view.panel.as_ref().map(|p| p.name.as_str()), Some("Busy"));
    assert!(view.panel_chosen);

    // K steps back to the row above.
    input(&mut m, LoopsInput::StepStack { delta: -1 });
    assert_eq!(m.view().panel.map(|p| p.name), Some("Failing".to_owned()));

    input(&mut m, LoopsInput::CloseStack);
    assert!(!m.view().panel_chosen);
}

#[test]
fn with_nothing_needing_you_the_first_row_opens() {
    let fresh = Build::new("Fresh", ChainState::Idle, 1)
        .add("Docs", ChainEntryState::Queued, None)
        .done();
    let running = Build::new("Busy", ChainState::Running, 2)
        .add("Search", ChainEntryState::Running, None)
        .done();
    let view = model(vec![fresh, running], Vec::new()).view();
    assert_eq!(view.panel.map(|p| p.name), Some("Busy".to_owned()));
}

#[test]
fn the_footer_routes_to_the_chain() {
    let fresh = Build::new("Fresh", ChainState::Idle, 1)
        .add("Docs", ChainEntryState::Queued, None)
        .done();
    let id = fresh.chain.id;
    let mut m = model(vec![fresh], Vec::new());
    let panel = m.view().panel.expect("open");
    let start = &panel.actions[0];
    assert_eq!(
        (start.action, start.label.as_str()),
        (StackAction::Start, "Start stack")
    );
    assert!(start.enabled);
    let effects = m.update(Event::Input(LoopsInput::StackAction {
        stack_id: panel.stack_id,
        action: StackAction::Start,
    }));
    assert_eq!(
        effects,
        [Effect::WriteLoops {
            write: super::super::LoopsWrite::Chain(id, super::super::ChainWrite::Start),
        }]
    );
}

fn node<'a>(panel: &'a StackPanelView, title: &str) -> &'a StackNodeView {
    panel
        .rows
        .iter()
        .find_map(|row| match &row.item {
            StackTreeItemView::Node(node) if node.title == title => Some(node),
            _ => None,
        })
        .expect("a node")
}

#[test]
fn a_queued_card_knows_where_alt_arrows_move_it() {
    let chain = Build::new("Tree", ChainState::Idle, 1)
        .add("A", ChainEntryState::Done, None)
        .add("B", ChainEntryState::Queued, Some(0))
        .add("C", ChainEntryState::Queued, Some(0))
        .add("D", ChainEntryState::Queued, Some(2))
        .done();
    let id = |i: usize| chain.entries[i].entry.plan_id.to_string();
    let (a, b) = (id(0), id(1));
    let m = model(vec![chain], Vec::new());
    let panel = m.view().panel.expect("open");

    let first = node(&panel, "A");
    assert!(!first.can_move && first.indent_parent.is_none() && !first.can_outdent);
    // B is the first of A's children: nothing above to stack on; out a level is main.
    let b_node = node(&panel, "B");
    assert_eq!(b_node.indent_parent, None);
    assert!(b_node.can_outdent);
    assert_eq!(b_node.outdent_parent, None);
    // C stacks on B with Alt+Right.
    assert_eq!(node(&panel, "C").indent_parent.as_deref(), Some(b.as_str()));
    // D, under C, moves out onto A.
    let d_node = node(&panel, "D");
    assert!(d_node.can_outdent);
    assert_eq!(d_node.outdent_parent.as_deref(), Some(a.as_str()));
}

#[test]
fn set_parent_and_add_under_write_the_tree() {
    let chain = Build::new("Tree", ChainState::Idle, 1)
        .add("A", ChainEntryState::Queued, None)
        .add("B", ChainEntryState::Queued, Some(0))
        .add("C", ChainEntryState::Queued, None)
        .done();
    let chain_id = chain.chain.id;
    let plan = |i: usize| chain.entries[i].entry.plan_id;
    let (a, b, c) = (plan(0), plan(1), plan(2));
    let mut m = model(vec![chain], Vec::new());
    let chain_input = |input: ChainInput| {
        Event::Input(LoopsInput::Chain {
            chain_id: chain_id.to_string(),
            input,
        })
    };
    let wrote = |write: ChainWrite| {
        vec![Effect::WriteLoops {
            write: super::super::LoopsWrite::Chain(chain_id, write),
        }]
    };
    use super::super::ChainWrite;

    // C dropped on B.
    assert_eq!(
        m.update(chain_input(ChainInput::SetParent {
            plan_id: c.to_string(),
            parent_plan_id: Some(b.to_string()),
        })),
        wrote(ChainWrite::SetParent(c, Some(b)))
    );
    // A onto its own child B makes a cycle; B onto A is where it is already: nothing is sent.
    for (plan, parent) in [(a, Some(b)), (b, Some(a))] {
        assert!(
            m.update(chain_input(ChainInput::SetParent {
                plan_id: plan.to_string(),
                parent_plan_id: parent.map(|p| p.to_string()),
            }))
            .is_empty()
        );
    }

    // The slot "+" opened under A adds there, and closes.
    input(
        &mut m,
        LoopsInput::OpenAddSlot {
            stack_id: format!("chain:{chain_id}"),
            parent_plan_id: Some(a.to_string()),
        },
    );
    let fresh = PlanId::new_v7();
    assert_eq!(
        m.update(chain_input(ChainInput::AddUnder {
            plan_ids: vec![fresh.to_string(), b.to_string()],
            parent_plan_id: Some(a.to_string()),
        })),
        wrote(ChainWrite::AddUnder(vec![fresh], Some(a)))
    );
    assert!(
        m.view()
            .panel
            .expect("open")
            .rows
            .iter()
            .all(|row| match &row.item {
                StackTreeItemView::AddSlot(slot) => !slot.open,
                StackTreeItemView::Node(_) => true,
            })
    );
}
