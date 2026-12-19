use ot_client::domain::{
    Chain, ChainSettings, Loop, LoopSettings, MIGRATED_QUEUE_CHAIN_NAME, UnixMillis, WorkStatus,
};
use ot_client::{Change, EntityChanged};

use super::*;
use crate::app::{App, AppConfig, ConnectionEvent, Event as AppEvent};
use crate::client::{AppClient, FailureKind};
use crate::memory::MemoryDaemon;
use crate::testing::{plan, task};

fn item(
    plan_id: PlanId,
    title: &str,
    state: ChainEntryState,
    done: u32,
    total: u32,
    stacks_on: Option<PlanId>,
) -> ChainItem {
    ChainItem {
        entry: ot_client::domain::ChainEntry {
            chain_id: ChainId::new_v7(),
            plan_id,
            parent_plan_id: None,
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
        tasks_done: done,
        tasks_total: total,
        repository_id: None,
        run_status: None,
        stacks_on,
    }
}

fn chain(state: ChainState, entries: Vec<ChainItem>) -> ChainDetail {
    ChainDetail {
        chain: Chain {
            id: ChainId::new_v7(),
            name: MIGRATED_QUEUE_CHAIN_NAME.to_owned(),
            state,
            settings: ChainSettings::default(),
            origin: LoopOrigin::User,
            parent_loop_id: None,
            access_cap: None,
            stop_requested_at: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
        },
        entries,
        delegated: Vec::new(),
    }
}

fn looped(title: &str, state: LoopState, parent: Option<&LoopItem>) -> LoopItem {
    LoopItem {
        looped: Loop {
            id: LoopId::new_v7(),
            plan_id: PlanId::new_v7(),
            state,
            settings: LoopSettings::default(),
            origin: if parent.is_some() {
                LoopOrigin::Agent
            } else {
                LoopOrigin::User
            },
            parent_loop_id: parent.map(|p| p.looped.id),
            depth: parent.map_or(0, |p| p.looped.depth + 1),
            access_cap: None,
            failure_reason: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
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
        repository_id: None,
    }
}

/// An overview holding `chains` and `loops`, each loop sorted where `loop.overview` puts it.
fn overview(chains: Vec<ChainDetail>, loops: Vec<LoopItem>) -> LoopsOverview {
    let mut out = LoopsOverview {
        max_concurrent: 3,
        chains,
        ..LoopsOverview::default()
    };
    for item in loops {
        match item.looped.state {
            LoopState::Running | LoopState::Waiting => out.active.push(item),
            LoopState::Paused => out.paused.push(item),
            _ => out.recent.push(item),
        }
    }
    out
}

fn model(overview: LoopsOverview) -> LoopsModel {
    let mut model = LoopsModel::default();
    model.set_online(true);
    model.update(Event::Refresh);
    model.update(Event::Loaded {
        generation: 1,
        overview,
    });
    model
}

/// A model holding one chain, and that chain's editor.
fn with_chain(c: ChainDetail) -> (LoopsModel, ChainId) {
    let id = c.chain.id;
    (model(overview(vec![c], Vec::new())), id)
}

fn panel(m: &LoopsModel, id: ChainId) -> ChainPanelView {
    m.view()
        .chains
        .into_iter()
        .find(|p| p.chain_id == id.to_string())
        .expect("the chain's panel")
}

fn on(id: ChainId, input: ChainInput) -> Event {
    Event::Input(LoopsInput::Chain {
        chain_id: id.to_string(),
        input,
    })
}

fn wrote(id: ChainId, write: ChainWrite) -> Effect {
    Effect::WriteLoops {
        write: LoopsWrite::Chain(id, write),
    }
}

fn ids(n: usize) -> Vec<PlanId> {
    (0..n).map(|_| PlanId::new_v7()).collect()
}

fn refused() -> ClientFailure {
    ClientFailure {
        kind: FailureKind::Conflict,
        message: "already queued".to_owned(),
        field: None,
        conflict: None,
    }
}

#[test]
fn moving_computes_the_whole_queued_list() {
    let p = ids(3);
    assert_eq!(move_by(&p, p[0], 1), Some(vec![p[1], p[0], p[2]]));
    assert_eq!(move_by(&p, p[2], -1), Some(vec![p[0], p[2], p[1]]));
    assert_eq!(move_by(&p, p[0], -1), None);
    assert_eq!(move_by(&p, p[2], 1), None);
    assert_eq!(
        move_before(&p, p[2], Some(p[0])),
        Some(vec![p[2], p[0], p[1]])
    );
    assert_eq!(move_before(&p, p[0], None), Some(vec![p[1], p[2], p[0]]));
    assert_eq!(move_before(&p, p[0], Some(p[1])), None, "already there");
    assert_eq!(move_before(&p, p[0], Some(p[0])), None);
    assert_eq!(move_before(&p, p[0], Some(PlanId::new_v7())), None);
}

#[test]
fn before_a_chain_starts_its_panel_totals_and_numbers_the_stack() {
    let p = ids(3);
    let (m, id) = with_chain(chain(
        ChainState::Idle,
        vec![
            item(p[0], "One", ChainEntryState::Queued, 0, 3, None),
            item(p[1], "Two", ChainEntryState::Queued, 0, 5, Some(p[0])),
            item(p[2], "Three", ChainEntryState::Queued, 0, 4, Some(p[1])),
        ],
    ));
    let panel = panel(&m, id);
    assert_eq!(panel.name, MIGRATED_QUEUE_CHAIN_NAME);
    assert_eq!(panel.phase, ChainPhase::Building);
    assert_eq!(panel.status_label, None);
    assert_eq!(panel.summary, "3 plans · 12 tasks");
    let notes: Vec<_> = panel.cards.iter().map(|c| c.stack_note.as_str()).collect();
    assert_eq!(notes, ["from main", "stacks on 1", "stacks on 2"]);
    assert_eq!(panel.cards[0].status, "feature · 3 tasks");
    let weights: Vec<_> = panel.segments.iter().map(|s| s.weight).collect();
    assert_eq!(weights, [3, 5, 4]);
    assert!(panel.start.enabled);
    assert_eq!(panel.start.label, "Start chain");
    assert!(!panel.stop.enabled && !panel.pause.enabled);
    assert!(panel.can_delete);
    assert!(!panel.cards[0].can_move_up && panel.cards[0].can_move_down);
    assert!(panel.cards[1].can_move_up && panel.cards[1].can_move_down);
    assert!(!panel.cards[2].can_move_down);
}

#[test]
fn an_empty_chain_cannot_start() {
    let (m, id) = with_chain(chain(ChainState::Idle, Vec::new()));
    let panel = panel(&m, id);
    assert!(!panel.start.enabled);
    assert_eq!(
        panel.start.reason.as_deref(),
        Some("Add a plan to the chain first.")
    );
    assert!(panel.empty_hint.is_some());
}

/// An entry with a number and no URL, in a repository whose remote is not known: the card still
/// names its draft PR, unlinked.
#[test]
fn a_done_entry_with_a_number_and_no_address_names_its_pr_unlinked() {
    let p = ids(1);
    let mut done = item(p[0], "One", ChainEntryState::Done, 2, 2, None);
    done.entry.pr_number = Some(4);
    let (m, id) = with_chain(chain(ChainState::Idle, vec![done]));
    let card = &panel(&m, id).cards[0];
    assert_eq!(card.pr_label.as_deref(), Some("Draft PR #4"));
    assert_eq!(card.pr_url, None);

    let none = item(p[0], "One", ChainEntryState::Done, 2, 2, None);
    let (m, id) = with_chain(chain(ChainState::Idle, vec![none]));
    assert_eq!(panel(&m, id).cards[0].pr_label, None);
}

#[test]
fn mid_run_a_chain_shows_progress_links_and_the_running_position() {
    let p = ids(3);
    let mut done = item(p[0], "One", ChainEntryState::Done, 5, 5, None);
    done.entry.pr_url = Some("https://example.com/pr/9".to_owned());
    done.entry.pr_number = Some(9);
    let running = item(p[1], "Two", ChainEntryState::Running, 1, 5, Some(p[0]));
    let queued = item(p[2], "Three", ChainEntryState::Queued, 0, 4, Some(p[1]));
    let (m, id) = with_chain(chain(ChainState::Running, vec![done, running, queued]));
    let panel = panel(&m, id);
    assert_eq!(panel.status_label.as_deref(), Some("Running"));
    assert_eq!(panel.summary, "Plan 2 of 3 · 6 of 14 tasks done");
    assert_eq!(panel.cards[0].pr_label.as_deref(), Some("Draft PR #9"));
    assert_eq!(
        panel.cards[0].pr_url.as_deref(),
        Some("https://example.com/pr/9")
    );
    assert_eq!(panel.cards[0].status, "Done · 5 of 5 tasks");
    assert_eq!(panel.cards[1].status, "Running · task 2 of 5");
    assert_eq!(panel.cards[1].progress, Some(0.2));
    assert_eq!(panel.cards[1].stack_note, "stacked on 1");
    assert_eq!(panel.cards[2].stack_note, "stacks on 2");
    assert!(!panel.cards[1].reorderable && panel.cards[2].reorderable);
    assert!(panel.cards[2].can_remove && !panel.cards[0].can_remove);
    assert_eq!(panel.segments[0].progress, 1.0);
    assert_eq!(panel.segments[1].progress, 0.2);
    assert!(panel.pause.enabled && panel.stop.enabled && !panel.start.enabled);
    assert!(!panel.settings.editable);
    assert!(!panel.can_delete, "a chain with a plan running stays");
    assert_eq!(
        m.view().keep_awake.as_deref(),
        Some("Keeps this Mac awake while loops run")
    );
    assert_eq!(
        panel.settings.summary[0],
        "Stacking on · stops if a plan fails"
    );
}

#[test]
fn a_plan_dropped_on_a_card_joins_then_moves_before_that_card() {
    let p = ids(4);
    let (mut m, id) = with_chain(chain(
        ChainState::Idle,
        vec![
            item(p[0], "A", ChainEntryState::Queued, 0, 2, None),
            item(p[1], "B", ChainEntryState::Queued, 0, 2, None),
        ],
    ));
    let effects = m.update(on(
        id,
        ChainInput::AddBefore {
            plan_id: p[2].to_string(),
            before: p[1].to_string(),
        },
    ));
    let add = LoopsWrite::Chain(id, ChainWrite::Add(vec![p[2]]));
    assert_eq!(effects, [Effect::WriteLoops { write: add.clone() }]);
    // The daemon appends it; the panel then places it before the card it was dropped on, and
    // reads the whole again.
    let mut appended = chain(
        ChainState::Idle,
        vec![
            item(p[0], "A", ChainEntryState::Queued, 0, 2, None),
            item(p[1], "B", ChainEntryState::Queued, 0, 2, None),
            item(p[2], "C", ChainEntryState::Queued, 0, 2, None),
        ],
    );
    appended.chain.id = id;
    let effects = m.update(Event::Written {
        write: add,
        outcome: Ok(Some(appended.clone())),
    });
    assert_eq!(
        effects,
        [
            wrote(id, ChainWrite::Reorder(vec![p[0], p[2], p[1]])),
            Effect::LoadLoops { generation: 2 },
        ]
    );
    // Placing happens once: a later add of another plan does not reorder.
    let effects = m.update(Event::Written {
        write: LoopsWrite::Chain(id, ChainWrite::Add(vec![p[3]])),
        outcome: Ok(Some(appended)),
    });
    assert!(
        effects
            .iter()
            .all(|e| !matches!(e, Effect::WriteLoops { .. }))
    );
    // A plan already in the chain, or a card that is not queued, sends nothing.
    let sent = |m: &mut LoopsModel, plan: PlanId, before: PlanId| {
        m.update(on(
            id,
            ChainInput::AddBefore {
                plan_id: plan.to_string(),
                before: before.to_string(),
            },
        ))
    };
    assert!(sent(&mut m, p[0], p[1]).is_empty());
    assert!(sent(&mut m, p[3], p[3]).is_empty());
}

#[test]
fn a_dropped_plan_stays_last_when_its_card_left_and_a_failed_add_forgets_it() {
    let p = ids(4);
    let (mut m, id) = with_chain(chain(
        ChainState::Running,
        vec![
            item(p[0], "A", ChainEntryState::Queued, 0, 2, None),
            item(p[1], "B", ChainEntryState::Queued, 0, 2, None),
        ],
    ));
    m.update(on(
        id,
        ChainInput::AddBefore {
            plan_id: p[2].to_string(),
            before: p[0].to_string(),
        },
    ));
    // The card started before the add landed: nothing to place it before.
    let mut started = chain(
        ChainState::Running,
        vec![
            item(p[0], "A", ChainEntryState::Running, 0, 2, None),
            item(p[1], "B", ChainEntryState::Queued, 0, 2, None),
            item(p[2], "C", ChainEntryState::Queued, 0, 2, None),
        ],
    );
    started.chain.id = id;
    let no_write = |effects: Vec<Effect>| {
        effects
            .iter()
            .all(|e| !matches!(e, Effect::WriteLoops { .. }))
    };
    assert!(no_write(m.update(Event::Written {
        write: LoopsWrite::Chain(id, ChainWrite::Add(vec![p[2]])),
        outcome: Ok(Some(started.clone())),
    })));
    // A refused add drops the placing, so a later add of the same plan only appends.
    let sent = m.update(on(
        id,
        ChainInput::AddBefore {
            plan_id: p[3].to_string(),
            before: p[1].to_string(),
        },
    ));
    assert_eq!(sent.len(), 1);
    m.update(Event::Written {
        write: LoopsWrite::Chain(id, ChainWrite::Add(vec![p[3]])),
        outcome: Err(refused()),
    });
    let mut appended = started;
    appended
        .entries
        .push(item(p[3], "D", ChainEntryState::Queued, 0, 2, None));
    assert!(no_write(m.update(Event::Written {
        write: LoopsWrite::Chain(id, ChainWrite::Add(vec![p[3]])),
        outcome: Ok(Some(appended)),
    })));
}

#[test]
fn reordering_sends_every_queued_entry_and_leaves_the_running_one_out() {
    let p = ids(4);
    let (mut m, id) = with_chain(chain(
        ChainState::Running,
        vec![
            item(p[0], "Run", ChainEntryState::Running, 0, 2, None),
            item(p[1], "A", ChainEntryState::Queued, 0, 2, None),
            item(p[2], "B", ChainEntryState::Queued, 0, 2, None),
            item(p[3], "C", ChainEntryState::Queued, 0, 2, None),
        ],
    ));
    let plan = |p: PlanId| p.to_string();
    assert_eq!(
        m.update(on(
            id,
            ChainInput::MoveUp {
                plan_id: plan(p[3])
            }
        )),
        [wrote(id, ChainWrite::Reorder(vec![p[1], p[3], p[2]]))]
    );
    // The first queued card cannot go above the running one; a running card cannot move.
    assert!(
        m.update(on(
            id,
            ChainInput::MoveUp {
                plan_id: plan(p[1])
            }
        ))
        .is_empty()
    );
    assert!(
        m.update(on(
            id,
            ChainInput::MoveDown {
                plan_id: plan(p[0])
            }
        ))
        .is_empty()
    );
    assert_eq!(
        m.update(on(
            id,
            ChainInput::Move {
                plan_id: plan(p[1]),
                before: None,
            }
        )),
        [wrote(id, ChainWrite::Reorder(vec![p[2], p[3], p[1]]))]
    );
    assert!(
        m.update(on(
            id,
            ChainInput::Remove {
                plan_id: plan(p[0])
            }
        ))
        .is_empty(),
        "a running plan cannot be removed"
    );
}

#[test]
fn a_chain_stop_asks_first_and_only_the_confirmation_writes() {
    let p = ids(1);
    let (mut m, id) = with_chain(chain(
        ChainState::Running,
        vec![item(p[0], "Run", ChainEntryState::Running, 0, 2, None)],
    ));
    let ask = || {
        Event::Input(LoopsInput::RequestStopChain {
            chain_id: id.to_string(),
        })
    };
    let confirm = || {
        Event::Input(LoopsInput::ConfirmStop {
            stop_children: false,
        })
    };
    assert!(m.update(ask()).is_empty());
    let confirm_view = m.view().confirm_stop.expect("asks");
    assert_eq!(confirm_view.heading, "Stop the chain?");
    assert_eq!(confirm_view.also_stop_children_label, None);
    assert!(m.update(Event::Input(LoopsInput::CancelStop)).is_empty());
    assert!(m.view().confirm_stop.is_none());
    assert!(
        m.update(confirm()).is_empty(),
        "a confirmation nobody asked for does nothing"
    );
    m.update(ask());
    assert_eq!(m.update(confirm()), [wrote(id, ChainWrite::Stop)]);
}

#[test]
fn chain_settings_change_only_while_it_is_not_working() {
    let p = ids(1);
    let (mut m, id) = with_chain(chain(
        ChainState::Idle,
        vec![item(p[0], "A", ChainEntryState::Queued, 0, 2, None)],
    ));
    assert_eq!(
        m.update(on(id, ChainInput::SetSkipOnFailure { skip: true })),
        [wrote(
            id,
            ChainWrite::Settings(ChainSettingsPatch {
                on_failure: Some(OnFailure::Skip),
                ..ChainSettingsPatch::default()
            })
        )]
    );
    let (mut running, id) = with_chain(chain(
        ChainState::Running,
        vec![item(p[0], "A", ChainEntryState::Running, 0, 2, None)],
    ));
    assert!(
        running
            .update(on(id, ChainInput::SetStack { stack: false }))
            .is_empty()
    );
}

#[test]
fn keep_order_sends_a_settings_write_and_the_view_reflects_the_stored_value() {
    let p = ids(1);
    let mut detail = chain(
        ChainState::Idle,
        vec![item(p[0], "A", ChainEntryState::Queued, 0, 2, None)],
    );
    let (mut m, id) = with_chain(detail.clone());
    assert!(!panel(&m, id).settings.keep_order);
    assert_eq!(
        m.update(on(id, ChainInput::SetKeepOrder { keep: true })),
        [wrote(
            id,
            ChainWrite::Settings(ChainSettingsPatch {
                keep_order: Some(true),
                ..ChainSettingsPatch::default()
            })
        )]
    );
    detail.chain.settings.keep_order = true;
    let (stored, id) = with_chain(detail);
    assert!(panel(&stored, id).settings.keep_order);
}

#[test]
fn reads_fold_and_the_view_reloads_while_anything_works() {
    let running = looped("Running", LoopState::Running, None);
    let mut m = model(overview(Vec::new(), vec![running.clone()]));
    assert_eq!(
        m.update(Event::RunMoved),
        [Effect::LoadLoops { generation: 2 }]
    );
    assert!(
        m.update(Event::RunMoved).is_empty(),
        "folded into one follow-up"
    );
    let again = m.update(Event::Loaded {
        generation: 2,
        overview: overview(Vec::new(), vec![running]),
    });
    assert_eq!(again, [Effect::LoadLoops { generation: 3 }]);
    // Nothing at work: tasks moving read nothing.
    let mut idle = model(overview(
        vec![chain(ChainState::Idle, Vec::new())],
        Vec::new(),
    ));
    assert!(idle.update(Event::RunMoved).is_empty());
}

#[test]
fn the_slots_header_counts_running_and_waiting_loops() {
    let a = looped("A", LoopState::Running, None);
    let b = looped("B", LoopState::Running, None);
    let c = looped("C", LoopState::Waiting, None);
    let d = looped("D", LoopState::Waiting, None);
    let view = model(overview(Vec::new(), vec![a, b, c, d])).view();
    assert!(view.loaded);
    assert_eq!((view.slots_used, view.slots_total), (2, 3));
    assert_eq!(view.slots_label, "2 of 3 slots");
    assert_eq!(view.waiting_label.as_deref(), Some("2 waiting for a slot"));
    let statuses: Vec<String> = view
        .tree
        .iter()
        .map(|node| match node {
            LoopNodeView::Loop { row, .. } => row.status.clone(),
            LoopNodeView::Chain { chain, .. } => chain.name.clone(),
        })
        .collect();
    assert_eq!(
        statuses,
        [
            "Running · task 2 of 4",
            "Running · task 2 of 4",
            "Waiting for a slot · 1st in line",
            "Waiting for a slot · 2nd in line",
        ]
    );
    let empty = model(overview(Vec::new(), Vec::new())).view();
    assert!(empty.tree.is_empty());
    assert!(empty.empty_hint.is_some());
    assert_eq!(empty.waiting_label, None);
    assert_eq!(empty.keep_awake, None);
}

#[test]
fn the_tree_puts_children_under_their_parent_and_chain_loops_under_the_chain() {
    let root = looped("Root", LoopState::Running, None);
    let child = looped("Child", LoopState::Paused, Some(&root));
    let grandchild = looped("Grandchild", LoopState::Waiting, Some(&child));
    // A chain the root delegated, whose running entry's loop delegated a loop of its own.
    let mut entry = item(
        PlanId::new_v7(),
        "In chain",
        ChainEntryState::Running,
        0,
        2,
        None,
    );
    let mut in_chain = looped("In chain", LoopState::Running, Some(&root));
    entry.entry.loop_id = Some(in_chain.looped.id);
    let mut delegated = chain(ChainState::Running, vec![entry]);
    delegated.chain.name = "Follow-ups".to_owned();
    delegated.chain.parent_loop_id = Some(root.looped.id);
    delegated.chain.origin = LoopOrigin::Agent;
    in_chain.chain_id = Some(delegated.chain.id);
    let from_chain = looped("From chain", LoopState::Running, Some(&in_chain));
    // An orphan: its parent finished and is not in the tree.
    let gone = looped("Gone", LoopState::Done, None);
    let orphan = looped("Orphan", LoopState::Running, Some(&gone));
    // A chain that is only being built stays out of the tree but keeps its editor.
    let idle = chain(ChainState::Idle, Vec::new());

    let m = model(overview(
        vec![delegated, idle],
        vec![root, child, grandchild, in_chain, from_chain, gone, orphan],
    ));
    let view = m.view();
    let drawn: Vec<(u32, String)> = view
        .tree
        .iter()
        .map(|node| match node {
            LoopNodeView::Loop { depth, row } => (*depth, row.title.clone()),
            LoopNodeView::Chain { depth, chain } => (*depth, format!("chain {}", chain.name)),
        })
        .collect();
    let expect = |d: u32, t: &str| (d, t.to_owned());
    assert_eq!(
        drawn,
        [
            expect(0, "Root"),
            expect(1, "Child"),
            expect(2, "Grandchild"),
            expect(1, "chain Follow-ups"),
            expect(2, "From chain"),
            expect(0, "Orphan"),
        ]
    );
    let LoopNodeView::Loop { row, .. } = &view.tree[0] else {
        panic!("the root is a loop");
    };
    assert_eq!(row.children, 2, "a loop and a chain");
    assert_eq!(row.origin_label, None);
    let LoopNodeView::Loop { row, .. } = &view.tree[1] else {
        panic!("the child is a loop");
    };
    assert_eq!(row.status, "Proposed");
    assert_eq!(row.origin_label.as_deref(), Some("Delegated by an agent"));
    assert_eq!(row.resume.as_ref().map(|a| a.label.as_str()), Some("Start"));
    let LoopNodeView::Loop { row, .. } = &view.tree[2] else {
        panic!("the grandchild is a loop");
    };
    assert!(!row.delegate.enabled, "a grandchild cannot delegate");
    assert_eq!(view.chains.len(), 2, "every chain keeps its editor");
    assert_eq!(view.recent.len(), 1);
    assert!(!view.recent_open);
    assert_eq!(view.recent_label, "Recent · 1");
}

#[test]
fn recent_starts_closed_and_toggles() {
    let mut failed = looped("Failed", LoopState::Failed, None);
    failed.looped.failure_reason = Some("tests failed".to_owned());
    failed.attempts = 2;
    let mut m = model(overview(Vec::new(), vec![failed]));
    let row = &m.view().recent[0];
    assert_eq!(row.status, "Failed");
    assert_eq!(row.failure.as_deref(), Some("tests failed"));
    assert_eq!(row.attempts_label.as_deref(), Some("Attempt 2"));
    assert_eq!(row.resume.as_ref().map(|a| a.label.as_str()), Some("Retry"));
    assert!(row.can_delete && !row.stop.enabled);
    m.update(Event::Input(LoopsInput::ToggleRecent));
    assert!(m.view().recent_open);
    m.update(Event::Input(LoopsInput::ToggleRecent));
    assert!(!m.view().recent_open);
}

#[test]
fn stopping_a_loop_offers_to_stop_its_children_too() {
    let root = looped("Root", LoopState::Running, None);
    let child = looped("Child", LoopState::Running, Some(&root));
    let proposed = looped("Proposed", LoopState::Paused, Some(&root));
    let done = looped("Done child", LoopState::Done, Some(&root));
    let root_id = root.looped.id;
    let mut m = model(overview(Vec::new(), vec![root, child, proposed, done]));
    m.update(Event::Input(LoopsInput::RequestStopLoop {
        loop_id: root_id.to_string(),
    }));
    let confirm = m.view().confirm_stop.expect("asks");
    assert_eq!(confirm.heading, "Stop the loop?");
    assert_eq!(
        confirm.also_stop_children_label.as_deref(),
        Some("Also stop 2 children"),
        "a finished child is not stopped"
    );
    assert_eq!(
        m.update(Event::Input(LoopsInput::ConfirmStop {
            stop_children: true
        })),
        [Effect::WriteLoops {
            write: LoopsWrite::StopLoop {
                id: root_id,
                stop_children: true
            }
        }]
    );
    // A loop with no children asks plainly; a finished one cannot be stopped.
    let lone = looped("Lone", LoopState::Waiting, None);
    let finished = looped("Finished", LoopState::Done, None);
    let (lone_id, finished_id) = (lone.looped.id, finished.looped.id);
    let mut m = model(overview(Vec::new(), vec![lone, finished]));
    m.update(Event::Input(LoopsInput::RequestStopLoop {
        loop_id: finished_id.to_string(),
    }));
    assert!(m.view().confirm_stop.is_none());
    m.update(Event::Input(LoopsInput::RequestStopLoop {
        loop_id: lone_id.to_string(),
    }));
    assert_eq!(
        m.view()
            .confirm_stop
            .and_then(|c| c.also_stop_children_label),
        None
    );
}

#[test]
fn loop_actions_write_once_and_refuse_what_cannot_happen() {
    let root = looped("Root", LoopState::Running, None);
    let stopped = looped("Stopped", LoopState::Stopped, None);
    let (root_id, stopped_id) = (root.looped.id, stopped.looped.id);
    let busy_plan = root.looped.plan_id;
    let mut m = model(overview(Vec::new(), vec![root, stopped]));
    let free = PlanId::new_v7();
    let input = |i: LoopsInput| Event::Input(i);
    assert_eq!(
        m.update(input(LoopsInput::StartLoop {
            plan_id: free.to_string()
        })),
        [Effect::WriteLoops {
            write: LoopsWrite::StartLoop(free)
        }]
    );
    assert!(
        m.update(input(LoopsInput::StartLoop {
            plan_id: busy_plan.to_string()
        }))
        .is_empty(),
        "the plan guard: a plan with an active loop"
    );
    assert_eq!(
        m.update(input(LoopsInput::ResumeLoop {
            loop_id: stopped_id.to_string()
        })),
        [Effect::WriteLoops {
            write: LoopsWrite::ResumeLoop(stopped_id)
        }]
    );
    assert!(
        m.update(input(LoopsInput::ResumeLoop {
            loop_id: root_id.to_string()
        }))
        .is_empty(),
        "a running loop does not start again"
    );
    assert!(
        m.update(input(LoopsInput::DeleteLoop {
            loop_id: root_id.to_string()
        }))
        .is_empty(),
        "an active loop is not deleted"
    );
    assert_eq!(
        m.update(input(LoopsInput::SetAutoStartChildren {
            loop_id: root_id.to_string(),
            on: false
        })),
        [Effect::WriteLoops {
            write: LoopsWrite::LoopSettings(
                root_id,
                LoopSettingsPatch {
                    auto_start_children: Some(false),
                    ..LoopSettingsPatch::default()
                }
            )
        }]
    );
    assert_eq!(
        m.update(input(LoopsInput::DelegatePlan {
            parent_loop_id: root_id.to_string(),
            plan_id: free.to_string(),
        })),
        [Effect::WriteLoops {
            write: LoopsWrite::DelegatePlan {
                parent: root_id,
                plan_id: free
            }
        }]
    );
    assert!(
        m.update(input(LoopsInput::DelegateChain {
            parent_loop_id: root_id.to_string(),
            name: "  ".to_owned(),
            plan_ids: vec![free.to_string()],
        }))
        .is_empty(),
        "a chain needs a name"
    );
    assert_eq!(
        m.update(input(LoopsInput::CreateChain {
            name: " Nightly ".to_owned(),
            plan_ids: Vec::new(),
        })),
        [Effect::WriteLoops {
            write: LoopsWrite::CreateChain {
                name: "Nightly".to_owned(),
                plan_ids: Vec::new()
            }
        }]
    );
}

#[test]
fn a_loop_with_five_children_cannot_delegate_more() {
    let root = looped("Root", LoopState::Running, None);
    let mut loops = vec![root.clone()];
    for n in 0..5 {
        loops.push(looped(
            &format!("Child {n}"),
            LoopState::Running,
            Some(&root),
        ));
    }
    let m = model(overview(Vec::new(), loops));
    let LoopNodeView::Loop { row, .. } = &m.view().tree[0] else {
        panic!("the root is a loop");
    };
    assert_eq!(row.children, 5);
    assert_eq!(
        row.delegate.reason.as_deref(),
        Some("A loop has at most 5 children.")
    );
}

#[test]
fn a_change_from_another_client_reloads_the_loops() {
    for change in [
        Change::ChainChanged(ChainId::new_v7()),
        Change::LoopChanged(LoopId::new_v7()),
    ] {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(AppEvent::Connection(ConnectionEvent::Connected));
        let effects = app.update(AppEvent::EntityChanged(EntityChanged {
            event_id: 3,
            change,
            at: UnixMillis(1),
        }));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::LoadLoops { .. }))
        );
    }
}

#[test]
fn plan_rows_say_what_holds_them() {
    let a = plan("Queued plan", WorkStatus::Pending, 1);
    let b = plan("Free plan", WorkStatus::Pending, 2);
    let c = plan("Looping plan", WorkStatus::Pending, 3);
    let mut running = looped("Looping plan", LoopState::Running, None);
    running.looped.plan_id = c.id;
    let m = model(overview(
        vec![chain(
            ChainState::Idle,
            vec![
                item(PlanId::new_v7(), "x", ChainEntryState::Queued, 0, 1, None),
                item(a.id, "Queued plan", ChainEntryState::Queued, 0, 1, None),
            ],
        )],
        vec![running],
    ));
    let snap = |p: ot_client::domain::Plan| crate::plans::PlanSnapshot {
        plan: p,
        tasks: Vec::new(),
        task_titles: Vec::new(),
        in_review: Vec::new(),
        queued: None,
        latest_run: None,
    };
    let catalog = crate::catalog::Catalog::default();
    let mut rows = vec![
        crate::plans::plan_row(&snap(a), &catalog),
        crate::plans::plan_row(&snap(b), &catalog),
        crate::plans::plan_row(&snap(c), &catalog),
    ];
    for row in &mut rows {
        m.mark(row);
    }
    assert_eq!(rows[0].loop_label.as_deref(), Some("In Queue · 2"));
    assert!(!rows[0].can_start_loop);
    assert_eq!(rows[1].loop_label, None);
    assert!(rows[1].can_start_loop);
    assert_eq!(rows[2].loop_label.as_deref(), Some("Loop running"));
    assert!(!rows[2].can_start_loop);
}

#[tokio::test]
async fn the_memory_daemon_orders_refuses_and_runs_a_chain() {
    let daemon = MemoryDaemon::empty();
    let mut plans = Vec::new();
    for n in 0..3 {
        let p = plan(&format!("Plan {n}"), WorkStatus::Pending, n);
        let t = task(p.id, 1, WorkStatus::Pending);
        plans.push(p.id);
        daemon.insert_plan(p, vec![t]);
    }
    let chains = AppClient::chain_list(&daemon).await.expect("read");
    assert_eq!(chains.len(), 1, "the migrated Queue");
    assert_eq!(chains[0].chain.name, MIGRATED_QUEUE_CHAIN_NAME);
    let id = chains[0].chain.id;
    daemon.chain_add(id, plans.clone()).await.expect("added");
    let again = daemon.chain_add(id, vec![plans[0]]).await;
    assert!(again.is_err_and(|f| f.kind == FailureKind::Conflict));
    let reordered = daemon
        .chain_reorder(id, vec![plans[2], plans[0], plans[1]])
        .await
        .expect("reordered");
    let order: Vec<_> = reordered.entries.iter().map(|i| i.entry.plan_id).collect();
    assert_eq!(order, [plans[2], plans[0], plans[1]]);
    assert!(daemon.chain_reorder(id, vec![plans[0]]).await.is_err());
    let started = daemon.chain_start(id).await.expect("started");
    assert_eq!(started.chain.state, ChainState::Running);
    assert_eq!(started.entries[0].entry.state, ChainEntryState::Running);
    let moved = daemon.chain_remove(id, plans[2]).await;
    assert!(moved.is_err(), "a running plan cannot be removed");
    let settled = daemon
        .settle_chain_entry(plans[2], ChainEntryState::Done, Some((7, "https://x/7")))
        .expect("settled");
    assert_eq!(settled.entries[1].entry.state, ChainEntryState::Running);
    let stopped = daemon.chain_stop(id).await.expect("stopped");
    assert_eq!(stopped.chain.state, ChainState::Stopped);
    assert!(daemon.chain_pause(id).await.is_err());
    assert!(daemon.chain_start(ChainId::new_v7()).await.is_err());

    // Many chains: a second one, refused a plan the first holds.
    let other = daemon
        .chain_create("Nightly".to_owned(), Vec::new())
        .await
        .expect("created");
    assert_eq!(daemon.chain_list().await.expect("read").len(), 2);
    let held = daemon.chain_add(other.chain.id, vec![plans[1]]).await;
    assert!(held.is_err_and(|f| f.kind == FailureKind::Conflict));
    daemon.chain_delete(other.chain.id).await.expect("deleted");
    assert_eq!(daemon.chain_list().await.expect("read").len(), 1);
}

#[tokio::test]
async fn a_new_stacks_failure_default_follows_stacking_until_it_is_picked() {
    let daemon = MemoryDaemon::empty();
    let skips = |detail: ChainDetail| {
        let id = detail.chain.id;
        panel(&with_chain(detail).0, id).settings.skip_on_failure
    };
    let created = daemon
        .chain_create("New".to_owned(), Vec::new())
        .await
        .expect("created");
    let id = created.chain.id;
    assert!(created.chain.settings.stack);
    assert!(!skips(created), "a stacked chain stops on failure");
    let stack = |stack: bool| ChainSettingsPatch {
        stack: Some(stack),
        ..ChainSettingsPatch::default()
    };
    let unstacked = daemon
        .chain_update_settings(id, stack(false))
        .await
        .expect("unstacked");
    assert!(skips(unstacked), "an unstacked chain skips by default");
    let restacked = daemon
        .chain_update_settings(id, stack(true))
        .await
        .expect("stacked");
    assert!(!skips(restacked));
    daemon
        .chain_update_settings(
            id,
            ChainSettingsPatch {
                on_failure: Some(OnFailure::Stop),
                ..ChainSettingsPatch::default()
            },
        )
        .await
        .expect("picked");
    let kept = daemon
        .chain_update_settings(id, stack(false))
        .await
        .expect("unstacked");
    assert!(!skips(kept), "a picked policy is kept");
}

#[tokio::test]
async fn the_memory_daemon_runs_loops_in_slots_and_delegates() {
    let daemon = MemoryDaemon::empty();
    let mut plans = Vec::new();
    for n in 0..6 {
        let p = plan(&format!("Plan {n}"), WorkStatus::Pending, n);
        plans.push(p.id);
        daemon.insert_plan(p, Vec::new());
    }
    let mut started = Vec::new();
    for plan in &plans[..4] {
        started.push(daemon.loop_start(*plan).await.expect("started"));
    }
    let states: Vec<LoopState> = started.iter().map(|s| s.looped.state).collect();
    assert_eq!(
        states,
        [
            LoopState::Running,
            LoopState::Running,
            LoopState::Running,
            LoopState::Waiting
        ],
        "three slots, the fourth waits"
    );
    let busy = daemon.loop_start(plans[0]).await;
    assert!(
        busy.is_err_and(|f| f.kind == FailureKind::Conflict),
        "the plan guard"
    );

    let root = started[0].looped.id;
    let child = daemon
        .loop_delegate(root, plans[4])
        .await
        .expect("delegated");
    assert_eq!(child.looped.parent_loop_id, Some(root));
    assert_eq!(child.looped.depth, 1);
    assert_eq!(child.looped.state, LoopState::Waiting, "slots are full");
    let chain = daemon
        .chain_delegate(root, "Follow-ups".to_owned(), vec![plans[5]])
        .await
        .expect("delegated");
    assert_eq!(chain.chain.parent_loop_id, Some(root));
    assert_eq!(chain.chain.state, ChainState::Running);

    let overview = daemon.loop_overview().await.expect("read");
    assert_eq!(overview.slots_in_use(), 3);
    assert_eq!(overview.waiting(), 2);
    assert_eq!(overview.active[0].attempts, 1);

    // Settling a running loop frees its slot for the oldest waiting one, a user's first.
    daemon
        .settle_loop(started[1].looped.id, LoopState::Done)
        .expect("settled");
    let overview = daemon.loop_overview().await.expect("read");
    assert_eq!(overview.recent.len(), 1);
    assert_eq!(overview.slots_in_use(), 3);
    assert!(
        overview
            .active
            .iter()
            .any(|i| i.looped.id == started[3].looped.id && i.looped.state == LoopState::Running)
    );

    let stopped = daemon.loop_stop(root, true).await.expect("stopped");
    assert_eq!(stopped.state, LoopState::Stopped);
    let overview = daemon.loop_overview().await.expect("read");
    let child_now = overview
        .recent
        .iter()
        .find(|i| i.looped.id == child.looped.id)
        .expect("the child stopped with its parent");
    assert_eq!(child_now.looped.state, LoopState::Stopped);
    let chain_now = overview
        .chains
        .iter()
        .find(|c| c.chain.id == chain.chain.id)
        .expect("the chain");
    assert_eq!(chain_now.chain.state, ChainState::Stopped);
    let again = daemon.loop_resume(root).await.expect("started again");
    assert_eq!(again.run.loop_id, Some(root));
}

#[tokio::test]
async fn the_app_draws_the_loops_view_from_the_daemon() {
    let daemon = MemoryDaemon::empty();
    let p = plan("Plan", WorkStatus::Pending, 1);
    let plan_id = p.id;
    daemon.insert_plan(p, vec![task(plan_id, 1, WorkStatus::Pending)]);
    let mut m = LoopsModel::default();
    m.set_online(true);
    let [Effect::LoadLoops { generation }] = m.update(Event::Refresh)[..] else {
        panic!("one read");
    };
    let overview = daemon.loop_overview().await.expect("read");
    m.update(Event::Loaded {
        generation,
        overview,
    });
    let [Effect::WriteLoops { write }] = &m.update(Event::Input(LoopsInput::StartLoop {
        plan_id: plan_id.to_string(),
    }))[..] else {
        panic!("one write");
    };
    assert_eq!(write, &LoopsWrite::StartLoop(plan_id));
    daemon.loop_start(plan_id).await.expect("started");
    let overview = daemon.loop_overview().await.expect("read");
    m.update(Event::Written {
        write: write.clone(),
        outcome: Ok(None),
    });
    m.update(Event::Loaded {
        generation: generation + 1,
        overview,
    });
    let view = m.view();
    assert_eq!(view.slots_label, "1 of 3 slots");
    let LoopNodeView::Loop { row, .. } = &view.tree[0] else {
        panic!("a loop");
    };
    assert_eq!(row.title, "Plan");
    assert_eq!(row.status, "Running · task 1 of 1");
    assert_eq!(row.settings_label, "Default agent");
    assert_eq!(view.chains[0].name, MIGRATED_QUEUE_CHAIN_NAME);
}

#[test]
fn the_slot_cap_writes_once_clamped_and_shows_at_once() {
    let mut m = model(overview(Vec::new(), Vec::new()));
    let effects = m.update(Event::Input(LoopsInput::SetMaxConcurrent { slots: 5 }));
    assert_eq!(
        effects,
        [Effect::WriteLoops {
            write: LoopsWrite::MaxConcurrent(5)
        }]
    );
    let view = m.view();
    assert_eq!((view.slots_total, view.slots_max), (5, 16));
    assert_eq!(view.slots_label, "0 of 5 slots");
    assert!(
        m.update(Event::Input(LoopsInput::SetMaxConcurrent { slots: 5 }))
            .is_empty(),
        "the cap it already has writes nothing"
    );
    let low = m.update(Event::Input(LoopsInput::SetMaxConcurrent { slots: 0 }));
    assert_eq!(
        low,
        [Effect::WriteLoops {
            write: LoopsWrite::MaxConcurrent(1)
        }]
    );
    let high = m.update(Event::Input(LoopsInput::SetMaxConcurrent { slots: 99 }));
    assert_eq!(
        high,
        [Effect::WriteLoops {
            write: LoopsWrite::MaxConcurrent(16)
        }]
    );
}

#[test]
fn a_plan_page_finds_its_loop_at_work_else_its_latest_finished_one() {
    let running = looped("Running", LoopState::Running, None);
    let done = looped("Done", LoopState::Done, None);
    let (running_plan, done_plan) = (
        running.looped.plan_id.to_string(),
        done.looped.plan_id.to_string(),
    );
    let view = model(overview(Vec::new(), vec![running, done])).view();
    let found = view.loop_of(&running_plan).expect("in the tree");
    assert_eq!(found.state, LoopStateView::Running);
    let found = view.loop_of(&done_plan).expect("in Recent");
    assert_eq!(found.state, LoopStateView::Done);
    assert!(view.loop_of(&PlanId::new_v7().to_string()).is_none());
}

#[tokio::test]
async fn the_memory_daemon_follows_the_slot_cap() {
    let daemon = MemoryDaemon::empty();
    let mut plans = Vec::new();
    for n in 0..2 {
        let p = plan(&format!("Plan {n}"), WorkStatus::Pending, n);
        plans.push(p.id);
        daemon.insert_plan(p, Vec::new());
    }
    daemon
        .set_setting(
            ot_client::domain::SettingsScope::Global,
            ot_client::domain::SettingKey::LoopsMaxConcurrent,
            serde_json::json!(1),
        )
        .await
        .expect("set");
    assert_eq!(
        daemon.loop_overview().await.expect("read").max_concurrent,
        1
    );
    let first = daemon.loop_start(plans[0]).await.expect("started");
    assert_eq!(first.looped.state, LoopState::Running);
    let second = daemon.loop_start(plans[1]).await.expect("started");
    assert_eq!(second.looped.state, LoopState::Waiting, "no slot is free");
}

#[tokio::test]
async fn the_memory_daemon_queues_many_in_order_skips_an_active_plan_and_reports_failures() {
    use ot_client::LoopStartResult;
    let daemon = MemoryDaemon::empty();
    let mut plans = Vec::new();
    for n in 0..6 {
        let p = plan(&format!("Plan {n}"), WorkStatus::Pending, n);
        plans.push(p.id);
        daemon.insert_plan(p, Vec::new());
    }
    daemon.loop_start(plans[0]).await.expect("running");
    let missing = PlanId::new_v7();
    let mut order = vec![plans[0], plans[1], plans[2], missing];
    order.extend(&plans[3..]);
    order.push(plans[1]);
    let outcomes = daemon.loop_start_many(order).await.expect("answered");
    let named: Vec<PlanId> = outcomes.iter().map(|o| o.plan_id).collect();
    assert_eq!(
        named,
        [
            plans[0], plans[1], plans[2], missing, plans[3], plans[4], plans[5]
        ],
        "the order given, a repeat once"
    );
    assert!(matches!(outcomes[0].result, LoopStartResult::AlreadyQueued));
    assert!(matches!(outcomes[3].result, LoopStartResult::Failed { .. }));
    let states: Vec<LoopState> = outcomes
        .iter()
        .filter_map(|o| match &o.result {
            LoopStartResult::Started { started, .. } => Some(started.looped.state),
            _ => None,
        })
        .collect();
    assert_eq!(
        states,
        [
            LoopState::Running,
            LoopState::Running,
            LoopState::Waiting,
            LoopState::Waiting,
            LoopState::Waiting
        ],
        "one slot was taken: two more start, three wait, in order"
    );
    // One summary names the skipped plan and the failure together.
    let titles: Vec<(PlanId, String)> = plans
        .iter()
        .enumerate()
        .map(|(n, id)| (*id, format!("Plan {n}")))
        .collect();
    let toast = super::queue::summary(&titles, &outcomes).expect("a summary");
    let text = format!("{:?}", toast.into_spec());
    assert!(text.contains("Queued 5 of 7 plans"), "{text}");
    assert!(text.contains("Plan 0: it already has a loop"), "{text}");
}

#[test]
fn queue_selected_sends_one_write_in_the_order_ticked_and_leaves_the_mode() {
    let busy = looped("Busy", LoopState::Running, None);
    let busy_plan = busy.looped.plan_id;
    let mut m = model(overview(Vec::new(), vec![busy]));
    let (a, b) = (PlanId::new_v7(), PlanId::new_v7());
    let input = |i: LoopsInput| Event::Input(i);
    let toggle = |plan: PlanId, title: &str| LoopsInput::TogglePlanSelected {
        plan_id: plan.to_string(),
        title: title.to_owned(),
    };
    assert!(
        m.update(input(toggle(a, "A"))).is_empty(),
        "ticks need the mode"
    );
    assert_eq!(m.selection_view().count, 0);
    m.update(input(LoopsInput::SelectPlans { on: true }));
    m.update(input(toggle(b, "B")));
    m.update(input(toggle(busy_plan, "Busy")));
    m.update(input(toggle(a, "A")));
    let view = m.selection_view();
    assert_eq!(
        (view.count, view.queue_label.as_str()),
        (2, "Queue 2 plans")
    );
    assert_eq!(
        m.update(input(LoopsInput::QueueSelected)),
        [Effect::WriteLoops {
            write: LoopsWrite::QueueMany(vec![(b, "B".to_owned()), (a, "A".to_owned())])
        }],
        "a plan with a loop cannot be ticked; the rest keep the order ticked"
    );
    assert!(!m.selection_view().selecting, "the mode ends");
    assert!(m.update(input(LoopsInput::QueueSelected)).is_empty());
}

#[test]
fn full_slots_make_start_a_queue_with_a_tip() {
    let mut open = overview(Vec::new(), vec![looped("One", LoopState::Running, None)]);
    open.max_concurrent = 2;
    assert_eq!(model(open).full_slots_tip(), None);
    let mut full = overview(
        Vec::new(),
        vec![
            looped("One", LoopState::Running, None),
            looped("Two", LoopState::Running, None),
        ],
    );
    full.max_concurrent = 2;
    assert_eq!(
        model(full).full_slots_tip().as_deref(),
        Some("All 2 loop slots are busy; it starts when one frees up")
    );
}
