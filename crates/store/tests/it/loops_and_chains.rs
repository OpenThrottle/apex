//! Loops and chains (OT plan 01a25266): the plan guard of decision 4, loops by id with their
//! attempts and delegation limits, chains by id running side by side, what a restart leaves, the
//! change events, and ADR-25's unlink guard extended to active loops.

use ot_api::domain::{
    ChainEntryState, ChainId, ChainNode, ChainRefusal, ChainSettings, ChainState, ChatAccess,
    LoopId, LoopOrigin, LoopOverrides, LoopRefusal, LoopState, MAX_CHILDREN_PER_LOOP, NewPlan,
    NewProject, NewRepository, OnFailure, PlanHolder, PlanId, ProjectId, RunId, RunStatus,
    ready_entries,
};
use ot_api::{ChainDetail, ChainSettingsPatch, Change, LoopSettingsPatch};
use ot_store::{
    ChainEntryBegin, ChainEntryStart, INTERRUPTED_REASON, NewChain, NewLoop, NewRun, Refusal,
    Store, StoreError,
};
use sqlx::SqliteConnection;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn plan_in(store: &Store, project: Option<ProjectId>) -> anyhow::Result<PlanId> {
    Ok(store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "feature".to_owned(),
            project_id: project,
            ..NewPlan::default()
        })
        .await?
        .id)
}

async fn plan(store: &Store) -> anyhow::Result<PlanId> {
    plan_in(store, None).await
}

fn user_loop(plan_id: PlanId) -> NewLoop {
    NewLoop {
        plan_id,
        parent_loop_id: None,
        overrides: LoopOverrides::default(),
        access_cap: None,
    }
}

fn child_loop(plan_id: PlanId, parent: LoopId) -> NewLoop {
    NewLoop {
        plan_id,
        parent_loop_id: Some(parent),
        overrides: LoopOverrides::default(),
        access_cap: None,
    }
}

fn new_chain(name: &str, plan_ids: Vec<PlanId>) -> NewChain {
    NewChain {
        name: name.to_owned(),
        plan_ids,
        ..NewChain::default()
    }
}

fn loop_refusal<T: std::fmt::Debug>(result: Result<T, StoreError>) -> anyhow::Result<LoopRefusal> {
    match result {
        Err(StoreError::Refused(Refusal::Loop(refusal))) => Ok(refusal),
        other => anyhow::bail!("expected a loop refusal, got {other:?}"),
    }
}

fn chain_refusal<T: std::fmt::Debug>(
    result: Result<T, StoreError>,
) -> anyhow::Result<ChainRefusal> {
    match result {
        Err(StoreError::Refused(Refusal::Chain(refusal))) => Ok(refusal),
        other => anyhow::bail!("expected a chain refusal, got {other:?}"),
    }
}

/// The holder a `PlanBusy` refusal names.
fn holder<T: std::fmt::Debug>(result: Result<T, StoreError>) -> anyhow::Result<PlanHolder> {
    match loop_refusal(result)? {
        LoopRefusal::PlanBusy { holder, .. } => Ok(holder),
        other => anyhow::bail!("expected PlanBusy, got {other:?}"),
    }
}

async fn run_of(store: &Store, plan_id: PlanId) -> anyhow::Result<RunId> {
    Ok(store
        .register_run(plan_id, "stub".to_owned(), None, None)
        .await?
        .id)
}

/// Begin the chain's first queued entry, as the runner will.
async fn begin_next(store: &Store, chain: ChainId) -> anyhow::Result<(PlanId, ChainDetail)> {
    let detail = store.chain(chain).await?;
    let nodes: Vec<ChainNode> = detail
        .entries
        .iter()
        .map(|item| ChainNode::of(&item.entry, item.repository_id))
        .collect();
    let plan_id = ready_entries(&nodes)
        .first()
        .copied()
        .ok_or_else(|| anyhow::anyhow!("nothing ready"))?;
    let run_id = run_of(store, plan_id).await?;
    let detail = store
        .begin_chain_entry(
            chain,
            plan_id,
            ChainEntryStart {
                loop_id: LoopId::new_v7(),
                run_id,
                branch: Some(format!("ot/{plan_id}")),
                base_branch: Some("main".to_owned()),
                base_plan_id: None,
            },
        )
        .await?;
    Ok((plan_id, detail))
}

fn entry_state(detail: &ChainDetail, plan_id: PlanId) -> Option<ChainEntryState> {
    detail
        .entries
        .iter()
        .find(|item| item.entry.plan_id == plan_id)
        .map(|item| item.entry.state)
}

#[tokio::test]
async fn a_users_loop_waits_and_blocks_a_second_loop_of_its_plan() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = plan(&store).await?;
    let first = store.create_loop(user_loop(p)).await?;
    assert_eq!(first.state, LoopState::Waiting);
    assert_eq!(first.origin, LoopOrigin::User);
    assert_eq!(first.depth, 0);
    assert!(first.settings.auto_start_children);

    assert_eq!(
        holder(store.create_loop(user_loop(p)).await)?,
        PlanHolder::Loop {
            loop_id: first.id,
            state: LoopState::Waiting
        }
    );
    assert_eq!(
        store.plan_holder(p).await?,
        Some(PlanHolder::Loop {
            loop_id: first.id,
            state: LoopState::Waiting
        })
    );

    // A paused loop lets go of the plan, and starting it again asks the guard again.
    store.pause_loop(first.id).await?;
    assert_eq!(store.plan_holder(p).await?, None);
    let second = store.create_loop(user_loop(p)).await?;
    assert_eq!(
        holder(store.start_loop(first.id).await)?,
        PlanHolder::Loop {
            loop_id: second.id,
            state: LoopState::Waiting
        }
    );
    assert!(matches!(
        store.create_loop(user_loop(PlanId::new_v7())).await,
        Err(StoreError::NotFound("plan"))
    ));
    Ok(())
}

#[tokio::test]
async fn attempts_link_to_their_loop_and_a_retry_is_a_new_attempt() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = plan(&store).await?;
    let other = plan(&store).await?;
    let looped = store.create_loop(user_loop(p)).await?;

    // An attempt must be a run of the loop's plan.
    let stranger = run_of(&store, other).await?;
    assert!(matches!(
        store.begin_loop_attempt(looped.id, stranger).await,
        Err(StoreError::NotFound(_))
    ));
    let first = run_of(&store, p).await?;
    let running = store.begin_loop_attempt(looped.id, first).await?;
    assert_eq!(running.state, LoopState::Running);
    assert!(running.started_at.is_some());
    // Running cannot begin again, nor pause.
    assert!(matches!(
        loop_refusal(store.begin_loop_attempt(looped.id, first).await)?,
        LoopRefusal::IllegalTransition { .. }
    ));
    assert!(matches!(
        loop_refusal(store.pause_loop(looped.id).await)?,
        LoopRefusal::IllegalTransition { .. }
    ));
    let failed = store
        .settle_loop(looped.id, LoopState::Failed, Some("tests failed"))
        .await?;
    assert_eq!(failed.state, LoopState::Failed);
    assert_eq!(failed.failure_reason.as_deref(), Some("tests failed"));
    assert!(failed.finished_at.is_some());
    assert!(matches!(
        store.settle_loop(looped.id, LoopState::Waiting, None).await,
        Err(StoreError::Invalid(_))
    ));

    // A retry waits again and takes a second attempt.
    let retried = store.start_loop(looped.id).await?;
    assert_eq!(retried.state, LoopState::Waiting);
    assert_eq!(retried.failure_reason, None);
    let second = run_of(&store, p).await?;
    store.begin_loop_attempt(looped.id, second).await?;
    let done = store.settle_loop(looped.id, LoopState::Done, None).await?;
    assert_eq!(done.state, LoopState::Done);
    let attempts: Vec<RunId> = store
        .list_runs(p)
        .await?
        .into_iter()
        .map(|run| run.id)
        .collect();
    assert!(attempts.contains(&first) && attempts.contains(&second));
    // Done is final.
    assert!(matches!(
        loop_refusal(store.start_loop(looped.id).await)?,
        LoopRefusal::IllegalTransition { .. }
    ));
    assert_eq!(store.plan_loops(p).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_chain_entry_holds_its_plan_until_done_or_skipped() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = plan(&store).await?;
    let q = plan(&store).await?;
    let a = store
        .create_chain(NewChain {
            start: true,
            ..new_chain("a", vec![p, q])
        })
        .await?;
    let a_id = a.chain.id;
    assert_eq!(a.chain.state, ChainState::Running);

    // Queued: a loop, or another chain, is refused, naming the chain.
    let queued = PlanHolder::Chain {
        chain_id: a_id,
        name: "a".to_owned(),
        state: ChainEntryState::Queued,
    };
    assert_eq!(holder(store.create_loop(user_loop(p)).await)?, queued);
    assert_eq!(
        holder(store.create_chain(new_chain("b", vec![p])).await)?,
        queued
    );
    let b = store
        .create_chain(new_chain("b", Vec::new()))
        .await?
        .chain
        .id;
    assert_eq!(holder(store.chain_add(b, &[p]).await)?, queued);
    // In the same chain it is already there.
    assert!(matches!(
        chain_refusal(store.chain_add(a_id, &[p]).await)?,
        ChainRefusal::AlreadyInChain { .. }
    ));

    // Running: its loop is the holder, running, made by the chain.
    let (_, detail) = begin_next(&store, a_id).await?;
    let loop_id = detail.entries[0]
        .entry
        .loop_id
        .ok_or_else(|| anyhow::anyhow!("the entry has no loop"))?;
    let entry_loop = store
        .get_loop(loop_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no loop"))?;
    assert_eq!(entry_loop.state, LoopState::Running);
    assert_eq!(
        holder(store.create_loop(user_loop(p)).await)?,
        PlanHolder::Loop {
            loop_id,
            state: LoopState::Running
        }
    );

    // Failed: the loop failed with it, and the entry still holds the plan.
    let after = store
        .finish_chain_entry(a_id, p, ChainEntryState::Failed, Some("boom"))
        .await?;
    assert_eq!(entry_state(&after, p), Some(ChainEntryState::Failed));
    let failed_loop = store.get_loop(loop_id).await?;
    assert_eq!(failed_loop.map(|l| l.state), Some(LoopState::Failed));
    assert_eq!(
        holder(store.create_loop(user_loop(p)).await)?,
        PlanHolder::Chain {
            chain_id: a_id,
            name: "a".to_owned(),
            state: ChainEntryState::Failed
        }
    );
    // Retrying the failed loop on its own is refused too: the chain holds the plan.
    assert!(matches!(
        holder(store.start_loop(loop_id).await)?,
        PlanHolder::Chain { .. }
    ));

    // A retry in its own chain is allowed; skipping releases the plan.
    store.chain_retry(a_id, p).await?;
    store
        .finish_chain_entry(a_id, p, ChainEntryState::Skipped, Some("not now"))
        .await?;
    assert_eq!(store.plan_holder(p).await?, None);
    store.chain_add(b, &[p]).await?;
    // Now b holds it, so a's skipped entry cannot be retried.
    assert_eq!(
        holder(store.chain_retry(a_id, p).await)?,
        PlanHolder::Chain {
            chain_id: b,
            name: "b".to_owned(),
            state: ChainEntryState::Queued
        }
    );
    Ok(())
}

#[tokio::test]
async fn chains_run_side_by_side_and_an_entry_waits_for_its_parent() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (p, q, r) = (
        plan(&store).await?,
        plan(&store).await?,
        plan(&store).await?,
    );
    let a = store
        .create_chain(NewChain {
            start: true,
            ..new_chain("a", vec![p, q])
        })
        .await?
        .chain
        .id;
    let b = store
        .create_chain(NewChain {
            start: true,
            ..new_chain("b", vec![r])
        })
        .await?
        .chain
        .id;
    begin_next(&store, a).await?;
    begin_next(&store, b).await?;
    assert_eq!(store.active_loops().await?.len(), 2);
    // q stacks on p, so it waits for p to be done.
    let run = run_of(&store, q).await?;
    let start = ChainEntryStart {
        loop_id: LoopId::new_v7(),
        run_id: run,
        branch: None,
        base_branch: None,
        base_plan_id: None,
    };
    assert!(matches!(
        store.begin_chain_entry(a, q, start.clone()).await,
        Err(StoreError::Invalid(_))
    ));
    // A chain that is not running begins nothing.
    store
        .finish_chain_entry(a, p, ChainEntryState::Done, None)
        .await?;
    store.pause_chain(a).await?;
    store.halt_chain(a).await?;
    assert!(matches!(
        chain_refusal(store.begin_chain_entry(a, q, start).await)?,
        ChainRefusal::ChainNotRunning {
            state: ChainState::Paused,
            ..
        }
    ));
    assert_eq!(
        store.list_chains().await?.len(),
        3,
        "a, b and the migrated Queue"
    );
    Ok(())
}

#[tokio::test]
async fn roots_of_one_chain_run_at_once_and_a_restart_interrupts_each() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (p, q) = (plan(&store).await?, plan(&store).await?);
    let mut new = new_chain("roots", vec![p, q]);
    new.settings.stack = false;
    new.start = true;
    let chain = store.create_chain(new).await?.chain.id;
    for plan_id in [p, q] {
        let run_id = run_of(&store, plan_id).await?;
        store
            .begin_chain_entry(
                chain,
                plan_id,
                ChainEntryStart {
                    loop_id: LoopId::new_v7(),
                    run_id,
                    branch: Some(format!("ot/{plan_id}")),
                    base_branch: Some("main".to_owned()),
                    base_plan_id: None,
                },
            )
            .await?;
    }
    let detail = store.chain(chain).await?;
    assert_eq!(entry_state(&detail, p), Some(ChainEntryState::Running));
    assert_eq!(entry_state(&detail, q), Some(ChainEntryState::Running));
    assert_eq!(store.active_loops().await?.len(), 2);
    // A running entry keeps the chain from being deleted.
    assert!(matches!(
        chain_refusal(store.delete_chain(chain).await)?,
        ChainRefusal::AnotherRunning { .. }
    ));

    let (interrupted, after) = store.mark_chain_interrupted(chain).await?;
    assert_eq!(interrupted, [p, q]);
    assert_eq!(after.chain.state, ChainState::Paused);
    for plan_id in [p, q] {
        assert_eq!(entry_state(&after, plan_id), Some(ChainEntryState::Failed));
    }
    assert!(store.active_loops().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_entry_restacks_within_its_chain_and_never_on_itself() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (p, q, r, x) = (
        plan(&store).await?,
        plan(&store).await?,
        plan(&store).await?,
        plan(&store).await?,
    );
    // A stacking chain is a line: p, then q on p, then r on q.
    let id = store
        .create_chain(new_chain("tree", vec![p, q, r]))
        .await?
        .chain
        .id;
    let other = store
        .create_chain(new_chain("other", vec![x]))
        .await?
        .chain
        .id;
    let parent_of = |detail: &ChainDetail, plan_id: PlanId| {
        detail
            .entries
            .iter()
            .find(|item| item.entry.plan_id == plan_id)
            .and_then(|item| item.entry.parent_plan_id)
    };
    // r moves up beside q, so both stack on p.
    let tree = store.chain_set_parent(id, r, Some(p)).await?;
    assert_eq!(parent_of(&tree, q), Some(p));
    assert_eq!(parent_of(&tree, r), Some(p));
    // Stacking p on its own descendant, on itself, or on another chain's plan is refused.
    assert!(matches!(
        chain_refusal(store.chain_set_parent(id, p, Some(q)).await)?,
        ChainRefusal::ParentCycle { .. }
    ));
    assert!(matches!(
        chain_refusal(store.chain_set_parent(id, p, Some(p)).await)?,
        ChainRefusal::ParentCycle { .. }
    ));
    assert!(matches!(
        chain_refusal(store.chain_set_parent(id, q, Some(x)).await)?,
        ChainRefusal::ParentNotInChain { .. }
    ));
    assert!(chain_refusal(store.chain_set_parent(other, x, Some(p)).await).is_ok());
    // q starts from the default branch; r still stacks on p.
    let tree = store.chain_set_parent(id, q, None).await?;
    assert_eq!(parent_of(&tree, q), None);
    assert_eq!(parent_of(&tree, r), Some(p));
    Ok(())
}

#[tokio::test]
async fn a_chain_is_built_and_reordered_as_a_tree() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mut ids = Vec::new();
    for _ in 0..7 {
        ids.push(plan(&store).await?);
    }
    let [a, b, c, d, e, f, x] = ids[..] else {
        anyhow::bail!("seven plans");
    };
    let tree_of = |detail: &ChainDetail| -> Vec<(usize, PlanId)> {
        detail
            .tree()
            .iter()
            .map(|row| (row.depth, row.item.entry.plan_id))
            .collect()
    };
    // A tree: a and c from main, b on a; each parent comes before its children.
    let chain = store
        .create_chain(NewChain {
            name: "tree".to_owned(),
            tree: vec![
                ot_api::ChainPlan::root(a),
                ot_api::ChainPlan::under(b, a),
                ot_api::ChainPlan::root(c),
            ],
            ..NewChain::default()
        })
        .await?;
    let id = chain.chain.id;
    assert_eq!(tree_of(&chain), [(0, a), (1, b), (0, c)]);
    // A parent named after its child, or not in the chain, is refused, and nothing is created.
    assert!(matches!(
        chain_refusal(
            store
                .create_chain(NewChain {
                    name: "backwards".to_owned(),
                    tree: vec![ot_api::ChainPlan::under(d, e), ot_api::ChainPlan::root(e)],
                    ..NewChain::default()
                })
                .await
        )?,
        ChainRefusal::ParentNotInChain { .. }
    ));
    // A flat list and a tree together are refused.
    assert!(matches!(
        store
            .create_chain(NewChain {
                name: "both".to_owned(),
                plan_ids: vec![d],
                tree: vec![ot_api::ChainPlan::root(e)],
                ..NewChain::default()
            })
            .await,
        Err(StoreError::Invalid(_))
    ));

    // Adding under a plan puts the new plans after its children; under main, after the roots.
    let added = store.chain_add_under(id, &[d, e], Some(a)).await?;
    assert_eq!(tree_of(&added), [(0, a), (1, b), (1, d), (1, e), (0, c)]);
    let added = store.chain_add_under(id, &[f], None).await?;
    assert_eq!(
        tree_of(&added),
        [(0, a), (1, b), (1, d), (1, e), (0, c), (0, f)]
    );
    // A parent from outside the chain is refused.
    assert!(matches!(
        chain_refusal(store.chain_add_under(id, &[x], Some(x)).await)?,
        ChainRefusal::ParentNotInChain { .. }
    ));
    // A plan already in the chain is refused, wherever it is added.
    assert!(matches!(
        chain_refusal(store.chain_add_under(id, &[b], None).await)?,
        ChainRefusal::AlreadyInChain { .. }
    ));

    // Siblings reorder among themselves; the rest of the tree keeps its order.
    let reordered = store
        .chain_reorder_children(id, Some(a), &[e, b, d])
        .await?;
    assert_eq!(
        tree_of(&reordered),
        [(0, a), (1, e), (1, b), (1, d), (0, c), (0, f)]
    );
    let reordered = store.chain_reorder_children(id, None, &[f, a, c]).await?;
    assert_eq!(
        tree_of(&reordered),
        [(0, f), (0, a), (1, e), (1, b), (1, d), (0, c)]
    );
    // A reorder must name exactly the queued siblings.
    assert!(matches!(
        store.chain_reorder_children(id, Some(a), &[e, b]).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store
            .chain_reorder_children(id, Some(a), &[e, b, d, c])
            .await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store.chain_reorder_children(id, Some(x), &[]).await,
        Err(StoreError::NotFound(_))
    ));

    // Re-parenting moves a plan's subtree with it.
    let moved = store.chain_set_parent(id, a, Some(c)).await?;
    assert_eq!(
        tree_of(&moved),
        [(0, f), (0, c), (1, a), (2, e), (2, b), (2, d)]
    );
    Ok(())
}

#[tokio::test]
async fn chain_writes_take_ids_and_keep_their_rules() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (p, q, r) = (
        plan(&store).await?,
        plan(&store).await?,
        plan(&store).await?,
    );
    let chain = store.create_chain(new_chain("c", vec![p, q, r])).await?;
    let id = chain.chain.id;
    assert_eq!(chain.chain.state, ChainState::Idle);
    assert!(chain.chain.settings.stack);

    let reordered = store.chain_reorder(id, &[r, p, q]).await?;
    let order: Vec<PlanId> = reordered.entries.iter().map(|i| i.entry.plan_id).collect();
    assert_eq!(order, [r, p, q]);
    store.chain_remove(id, q).await?;
    assert!(matches!(
        store.chain_reorder(id, &[r]).await,
        Err(StoreError::Invalid(_))
    ));

    let patched = store
        .update_chain_settings(
            id,
            ChainSettingsPatch {
                name: Some("renamed".to_owned()),
                stack: Some(false),
                model: "opus".to_owned().into(),
                ..ChainSettingsPatch::default()
            },
        )
        .await?;
    assert_eq!(patched.chain.name, "renamed");
    assert!(!patched.chain.settings.stack);
    assert_eq!(patched.chain.settings.model.as_deref(), Some("opus"));
    assert!(matches!(
        store
            .update_chain_settings(
                id,
                ChainSettingsPatch {
                    name: Some("  ".to_owned()),
                    ..ChainSettingsPatch::default()
                }
            )
            .await,
        Err(StoreError::Invalid(_))
    ));

    // The chain's model goes to the loop its entry starts.
    store.start_chain(id).await?;
    // The reorder moved r first, but removing q left r stacked on p, so p starts first.
    let (first, detail) = begin_next(&store, id).await?;
    assert_eq!(first, p);
    let loop_id = detail
        .entries
        .iter()
        .find(|item| item.entry.plan_id == p)
        .and_then(|item| item.entry.loop_id)
        .ok_or_else(|| anyhow::anyhow!("no loop"))?;
    let entry_loop = store
        .get_loop(loop_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no loop"))?;
    assert_eq!(entry_loop.settings.model.as_deref(), Some("opus"));
    // A chain with an entry running cannot be deleted; stopping waits for it.
    assert!(chain_refusal(store.delete_chain(id).await).is_ok());
    let stopped = store.stop_chain(id).await?;
    assert!(stopped.chain.stop_requested_at.is_some());
    assert!(matches!(
        chain_refusal(store.start_chain(id).await)?,
        ChainRefusal::StopPending { .. }
    ));
    let settled = store
        .finish_chain_entry(id, p, ChainEntryState::Done, None)
        .await?;
    assert_eq!(settled.chain.stop_requested_at, None);
    assert_eq!(
        store.get_loop(loop_id).await?.map(|l| l.state),
        Some(LoopState::Done)
    );
    let cleared = store.chain_clear_finished(id).await?;
    assert_eq!(cleared.entries.len(), 1);
    store.delete_chain(id).await?;
    assert!(matches!(
        store.chain(id).await,
        Err(StoreError::NotFound("chain"))
    ));
    Ok(())
}

#[tokio::test]
async fn children_inherit_and_respect_the_delegation_limits() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let root_plan = plan(&store).await?;
    let root = store
        .create_loop(NewLoop {
            overrides: LoopOverrides {
                driver: Some("claude".to_owned()),
                model: Some("opus".to_owned()),
                ..LoopOverrides::default()
            },
            ..user_loop(root_plan)
        })
        .await?;

    let child_plan = plan(&store).await?;
    let child = store
        .create_loop(NewLoop {
            overrides: LoopOverrides {
                model: Some("sonnet".to_owned()),
                ..LoopOverrides::default()
            },
            ..child_loop(child_plan, root.id)
        })
        .await?;
    assert_eq!(child.origin, LoopOrigin::Agent);
    assert_eq!(child.depth, 1);
    assert_eq!(child.parent_loop_id, Some(root.id));
    assert_eq!(child.state, LoopState::Waiting, "the parent auto-starts");
    assert_eq!(child.settings.driver.as_deref(), Some("claude"));
    assert_eq!(child.settings.model.as_deref(), Some("sonnet"));

    // With auto-start children off, the grandchild lands paused, and cannot delegate itself.
    store
        .update_loop_settings(
            child.id,
            LoopSettingsPatch {
                auto_start_children: Some(false),
                ..LoopSettingsPatch::default()
            },
        )
        .await?;
    let grandchild = store
        .create_loop(child_loop(plan(&store).await?, child.id))
        .await?;
    assert_eq!(grandchild.depth, 2);
    assert_eq!(grandchild.state, LoopState::Paused);
    assert!(!grandchild.settings.auto_start_children);
    assert!(matches!(
        loop_refusal(
            store
                .create_loop(child_loop(plan(&store).await?, grandchild.id))
                .await
        )?,
        LoopRefusal::TooDeep { .. }
    ));
    // A delegated chain under a parent that does not auto-start lands paused.
    let paused_chain = store
        .create_chain(NewChain {
            parent_loop_id: Some(child.id),
            ..new_chain("proposal", vec![plan(&store).await?])
        })
        .await?;
    assert_eq!(paused_chain.chain.state, ChainState::Paused);
    assert_eq!(paused_chain.chain.origin, LoopOrigin::Agent);

    // The root has one child; a chain counts as one whatever its length.
    let long = vec![
        plan(&store).await?,
        plan(&store).await?,
        plan(&store).await?,
    ];
    let chain = store
        .create_chain(NewChain {
            parent_loop_id: Some(root.id),
            ..new_chain("delegated", long)
        })
        .await?;
    assert_eq!(chain.chain.state, ChainState::Running);
    // Its entries' loops are the root's children, but the chain still counts once.
    begin_next(&store, chain.chain.id).await?;
    for _ in 2..MAX_CHILDREN_PER_LOOP {
        store
            .create_loop(child_loop(plan(&store).await?, root.id))
            .await?;
    }
    assert!(matches!(
        loop_refusal(
            store
                .create_loop(child_loop(plan(&store).await?, root.id))
                .await
        )?,
        LoopRefusal::TooManyChildren { .. }
    ));
    let children = store.loop_children(root.id).await?;
    assert_eq!(children.chains, [chain.chain.id]);
    assert_eq!(
        usize::try_from(MAX_CHILDREN_PER_LOOP)? - 1,
        children.loops.len(),
        "four direct loops; the chain entry's loop is the chain's"
    );

    // Deleting a parent unlinks its children; an active loop cannot be deleted.
    assert!(matches!(
        store.delete_loop(child.id).await,
        Err(StoreError::Invalid(_))
    ));
    store.stop_loop(child.id, Some("not needed")).await?;
    store.delete_loop(child.id).await?;
    let orphan = store
        .get_loop(grandchild.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("the grandchild went with its parent"))?;
    assert_eq!(orphan.parent_loop_id, None);
    Ok(())
}

#[tokio::test]
async fn active_loops_come_in_slot_order() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let parent = store.create_loop(user_loop(plan(&store).await?)).await?;
    let parent_run = run_of(&store, parent.plan_id).await?;
    store.begin_loop_attempt(parent.id, parent_run).await?;
    let agent = store
        .create_loop(child_loop(plan(&store).await?, parent.id))
        .await?;
    let user = store.create_loop(user_loop(plan(&store).await?)).await?;
    let order: Vec<LoopId> = store
        .active_loops()
        .await?
        .into_iter()
        .map(|l| l.id)
        .collect();
    assert_eq!(order, [parent.id, user.id, agent.id]);
    Ok(())
}

#[tokio::test]
async fn a_restart_fails_running_loops_and_pauses_their_chains() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (p, q) = (plan(&store).await?, plan(&store).await?);
    let chain = store
        .create_chain(NewChain {
            start: true,
            ..new_chain("c", vec![p])
        })
        .await?
        .chain
        .id;
    let (_, detail) = begin_next(&store, chain).await?;
    let entry_loop = detail.entries[0]
        .entry
        .loop_id
        .ok_or_else(|| anyhow::anyhow!("no loop"))?;
    let alone = store.create_loop(user_loop(q)).await?;
    let run = run_of(&store, q).await?;
    store.begin_loop_attempt(alone.id, run).await?;
    let waiting = store.create_loop(user_loop(plan(&store).await?)).await?;

    let (interrupted, after) = store.mark_chain_interrupted(chain).await?;
    assert_eq!(interrupted, [p]);
    assert_eq!(after.chain.state, ChainState::Paused);
    let entry = &after.entries[0].entry;
    assert_eq!(entry.state, ChainEntryState::Failed);
    assert_eq!(entry.failure_reason.as_deref(), Some(INTERRUPTED_REASON));
    assert!(entry.interrupted_at.is_some());
    assert_eq!(
        store.get_loop(entry_loop).await?.map(|l| l.state),
        Some(LoopState::Failed)
    );
    // A second pass finds nothing to do.
    assert!(store.mark_chain_interrupted(chain).await?.0.is_empty());

    assert_eq!(store.mark_loops_interrupted().await?, [alone.id]);
    let alone = store
        .get_loop(alone.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no loop"))?;
    assert_eq!(alone.state, LoopState::Failed);
    assert_eq!(alone.failure_reason.as_deref(), Some(INTERRUPTED_REASON));
    assert_eq!(
        store.get_loop(waiting.id).await?.map(|l| l.state),
        Some(LoopState::Waiting),
        "a waiting loop waits on"
    );
    Ok(())
}

#[tokio::test]
async fn changes_name_the_loop_or_chain() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let since = store
        .changes_after(0, 1000)
        .await?
        .last()
        .map_or(0, |event| event.event_id);
    let p = plan(&store).await?;
    let looped = store.create_loop(user_loop(p)).await?;
    store.pause_loop(looped.id).await?;
    // A repeat changes nothing and announces nothing.
    store.pause_loop(looped.id).await?;
    let chain = store
        .create_chain(new_chain("c", Vec::new()))
        .await?
        .chain
        .id;
    let replayed: Vec<Change> = store
        .changes_after(since, 100)
        .await?
        .into_iter()
        .map(|event| event.change)
        .collect();
    assert_eq!(
        replayed,
        [
            Change::LoopChanged(looped.id),
            Change::LoopChanged(looped.id),
            Change::ChainChanged(chain),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_repository_with_an_active_loop_cannot_be_unlinked() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let project = store
        .create_project(NewProject {
            name: "p".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project;
    let repo = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    store.link_repository(project.id, repo.id).await?;
    // The plan names no repository: it runs in the project's only one (ADR-25).
    let p = plan_in(&store, Some(project.id)).await?;
    let looped = store.create_loop(user_loop(p)).await?;
    match store.unlink_repository(project.id, repo.id).await {
        Err(StoreError::Refused(Refusal::RepositoryInUse { plans, .. })) => assert_eq!(plans, 1),
        other => anyhow::bail!("expected RepositoryInUse, got {other:?}"),
    }
    store.stop_loop(looped.id, None).await?;
    store.unlink_repository(project.id, repo.id).await?;
    Ok(())
}

#[tokio::test]
async fn a_new_chain_defaults_on_failure_by_stack_and_keeps_a_picked_one() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let create = |name: &str, settings: ChainSettings| {
        store.create_chain(NewChain {
            settings,
            ..new_chain(name, Vec::new())
        })
    };
    let stacked = create("stacked", ChainSettings::stacked(true)).await?;
    assert_eq!(stacked.chain.settings.on_failure, OnFailure::Stop);
    assert!(!stacked.chain.settings.on_failure_chosen);
    let unstacked = create("unstacked", ChainSettings::stacked(false)).await?;
    assert_eq!(unstacked.chain.settings.on_failure, OnFailure::Skip);
    assert!(!unstacked.chain.settings.on_failure_chosen);

    // An explicit policy is kept, even the one that is not the default for its stack.
    let mut explicit = ChainSettings::stacked(false);
    explicit.set_on_failure(OnFailure::Stop);
    let explicit = create("explicit", explicit).await?;
    assert_eq!(explicit.chain.settings.on_failure, OnFailure::Stop);
    assert!(explicit.chain.settings.on_failure_chosen);

    let set = |id: ChainId, patch: ChainSettingsPatch| store.update_chain_settings(id, patch);
    let stack = |stack: bool| ChainSettingsPatch {
        stack: Some(stack),
        ..ChainSettingsPatch::default()
    };
    // The default follows `stack`, both ways.
    let id = stacked.chain.id;
    let detail = set(id, stack(false)).await?;
    assert_eq!(detail.chain.settings.on_failure, OnFailure::Skip);
    let detail = set(id, stack(true)).await?;
    assert_eq!(detail.chain.settings.on_failure, OnFailure::Stop);
    // Once picked, it stays whatever `stack` becomes.
    let detail = set(
        id,
        ChainSettingsPatch {
            on_failure: Some(OnFailure::Stop),
            ..ChainSettingsPatch::default()
        },
    )
    .await?;
    assert!(detail.chain.settings.on_failure_chosen);
    let detail = set(id, stack(false)).await?;
    assert_eq!(detail.chain.settings.on_failure, OnFailure::Stop);
    let detail = set(explicit.chain.id, stack(true)).await?;
    assert_eq!(detail.chain.settings.on_failure, OnFailure::Stop);
    let detail = set(explicit.chain.id, stack(false)).await?;
    assert_eq!(detail.chain.settings.on_failure, OnFailure::Stop);
    // Switching both at once applies the picked one.
    let detail = set(
        unstacked.chain.id,
        ChainSettingsPatch {
            stack: Some(true),
            on_failure: Some(OnFailure::Skip),
            ..ChainSettingsPatch::default()
        },
    )
    .await?;
    assert_eq!(detail.chain.settings.on_failure, OnFailure::Skip);
    assert!(detail.chain.settings.on_failure_chosen);
    Ok(())
}

#[tokio::test]
async fn keep_order_round_trips_through_the_store() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plain = store.create_chain(new_chain("plain", Vec::new())).await?;
    assert!(!plain.chain.settings.keep_order);
    let kept = store
        .create_chain(NewChain {
            settings: ChainSettings {
                keep_order: true,
                ..ChainSettings::default()
            },
            ..new_chain("kept", Vec::new())
        })
        .await?;
    assert!(kept.chain.settings.keep_order);
    let set = |keep_order: Option<bool>| ChainSettingsPatch {
        keep_order,
        ..ChainSettingsPatch::default()
    };
    // An absent field leaves it alone; a present one switches it, both ways.
    let detail = store
        .update_chain_settings(kept.chain.id, set(None))
        .await?;
    assert!(detail.chain.settings.keep_order);
    let detail = store
        .update_chain_settings(kept.chain.id, set(Some(false)))
        .await?;
    assert!(!detail.chain.settings.keep_order);
    let detail = store
        .update_chain_settings(plain.chain.id, set(Some(true)))
        .await?;
    assert!(detail.chain.settings.keep_order);
    Ok(())
}

#[tokio::test]
async fn a_delegated_chain_needs_a_plan_and_a_name() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    assert!(matches!(
        store.create_chain(new_chain(" ", Vec::new())).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        chain_refusal(
            store
                .create_chain(NewChain {
                    start: true,
                    ..new_chain("empty", Vec::new())
                })
                .await
        )?,
        ChainRefusal::NothingQueued { .. }
    ));
    assert!(matches!(
        store
            .create_chain(NewChain {
                settings: ChainSettings {
                    driver: Some(String::new()),
                    ..ChainSettings::default()
                },
                ..new_chain("blank", Vec::new())
            })
            .await,
        Err(StoreError::Invalid(_))
    ));
    Ok(())
}

#[tokio::test]
async fn a_delegated_chains_loops_take_its_lineage_and_cap() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let root = store.create_loop(user_loop(plan(&store).await?)).await?;
    let entry_plan = plan(&store).await?;
    let chain = store
        .create_chain(NewChain {
            parent_loop_id: Some(root.id),
            access_cap: Some(ChatAccess::AutoAcceptEdits),
            ..new_chain("Delegated", vec![entry_plan])
        })
        .await?;
    assert_eq!(chain.chain.access_cap, Some(ChatAccess::AutoAcceptEdits));
    let (_, detail) = begin_next(&store, chain.chain.id).await?;
    let loop_id = detail
        .running()
        .and_then(|item| item.entry.loop_id)
        .ok_or_else(|| anyhow::anyhow!("no loop began"))?;
    let looped = store
        .get_loop(loop_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("the entry's loop is missing"))?;
    assert_eq!(looped.parent_loop_id, Some(root.id));
    assert_eq!(looped.depth, 1);
    assert_eq!(looped.origin, LoopOrigin::Agent);
    assert_eq!(looped.access_cap, Some(ChatAccess::AutoAcceptEdits));
    // The chain is the one child: its loop is not listed on its own.
    let children = store.loop_children(root.id).await?;
    assert!(children.loops.is_empty());
    assert_eq!(children.chains, vec![chain.chain.id]);

    // Deleting the parent unlinks the chain and its loop.
    store.stop_loop(root.id, None).await?;
    store.delete_loop(root.id).await?;
    assert_eq!(
        store.chain(chain.chain.id).await?.chain.parent_loop_id,
        None
    );
    assert_eq!(
        store
            .get_loop(loop_id)
            .await?
            .map(|item| item.parent_loop_id),
        Some(None)
    );
    Ok(())
}

/// A queued run of `plan_id` for loop `loop_id`, as `ot-loop` writes an attempt.
fn attempt(plan_id: PlanId, loop_id: Option<LoopId>) -> NewRun {
    NewRun {
        id: RunId::new_v7(),
        plan_id,
        driver: "stub".to_owned(),
        model: None,
        branch: Some(format!("ot/{plan_id}")),
        status: RunStatus::Queued,
        job_id: None,
        loop_id,
    }
}

/// The `loop_id` on run `id`'s row, as any reader on `conn` sees it.
async fn row_loop_id(conn: &mut SqliteConnection, id: RunId) -> anyhow::Result<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT loop_id FROM plan_runs WHERE id = ?1")
            .bind(id.to_string())
            .fetch_one(conn)
            .await?,
    )
}

#[tokio::test]
async fn a_loops_attempt_carries_its_loop_from_the_moment_it_is_created() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = plan(&store).await?;
    let looped = store.create_loop(user_loop(p)).await?;

    // A run written without the loop is refused, and nothing it wrote stays.
    let refused = store
        .begin_loop_attempt_with(looped.id, async |conn: &mut SqliteConnection| {
            store.create_run_in(conn, attempt(p, None)).await
        })
        .await;
    assert!(matches!(refused, Err(StoreError::Invalid(_))));
    assert!(store.list_runs(p).await?.is_empty());
    assert_eq!(
        store.get_loop(looped.id).await?.map(|it| it.state),
        Some(LoopState::Waiting)
    );

    let (running, run) = store
        .begin_loop_attempt_with(looped.id, async |conn: &mut SqliteConnection| {
            let run = store
                .create_run_in(conn, attempt(p, Some(looped.id)))
                .await?;
            // The row has its loop as it is inserted: there is no later link to wait for.
            let linked = row_loop_id(conn, run.id)
                .await
                .map_err(|err| StoreError::Invalid(err.to_string()))?;
            assert_eq!(linked, Some(looped.id.to_string()));
            Ok::<_, StoreError>(run)
        })
        .await?;
    assert_eq!(running.state, LoopState::Running);
    assert_eq!(run.loop_id, Some(looped.id));
    assert_eq!(run.status, RunStatus::Queued);
    Ok(())
}

#[tokio::test]
async fn a_chain_entrys_run_carries_its_loop_from_the_moment_it_is_created() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = plan(&store).await?;
    let chain = store
        .create_chain(NewChain {
            start: true,
            ..new_chain("c", vec![p])
        })
        .await?
        .chain
        .id;
    let loop_id = LoopId::new_v7();
    let begin = ChainEntryBegin {
        loop_id,
        base_branch: Some("main".to_owned()),
        base_plan_id: None,
    };

    // A run written without the entry's loop is refused, and the entry stays queued.
    let refused = store
        .begin_chain_entry_with(
            chain,
            p,
            begin.clone(),
            async |conn: &mut SqliteConnection| store.create_run_in(conn, attempt(p, None)).await,
        )
        .await;
    assert!(matches!(refused, Err(StoreError::Invalid(_))));
    assert!(store.list_runs(p).await?.is_empty());
    assert_eq!(
        entry_state(&store.chain(chain).await?, p),
        Some(ChainEntryState::Queued)
    );

    let (detail, run) = store
        .begin_chain_entry_with(chain, p, begin, async |conn: &mut SqliteConnection| {
            let run = store.create_run_in(conn, attempt(p, Some(loop_id))).await?;
            let linked = row_loop_id(conn, run.id)
                .await
                .map_err(|err| StoreError::Invalid(err.to_string()))?;
            assert_eq!(linked, Some(loop_id.to_string()));
            Ok::<_, StoreError>(run)
        })
        .await?;
    assert_eq!(run.loop_id, Some(loop_id));
    assert_eq!(entry_state(&detail, p), Some(ChainEntryState::Running));
    let entry = detail
        .entries
        .iter()
        .find(|item| item.entry.plan_id == p)
        .ok_or_else(|| anyhow::anyhow!("no entry"))?;
    assert_eq!(entry.entry.loop_id, Some(loop_id));
    assert_eq!(entry.entry.run_id, Some(run.id));
    assert_eq!(entry.entry.branch, run.branch);
    Ok(())
}

async fn queued_of(
    store: &Store,
    plan_id: PlanId,
) -> anyhow::Result<Option<ot_api::domain::PlanQueue>> {
    let page = store.page_plans(None, 100, None, None).await?;
    page.items
        .into_iter()
        .find(|item| item.plan.id == plan_id)
        .map(|item| item.queued)
        .ok_or_else(|| anyhow::anyhow!("plan {plan_id} is not listed"))
}

#[tokio::test]
async fn a_plan_with_no_loop_and_no_chain_is_not_queued() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = plan(&store).await?;
    assert_eq!(queued_of(&store, p).await?, None);
    Ok(())
}

#[tokio::test]
async fn waiting_loops_are_numbered_in_the_claim_order() -> anyhow::Result<()> {
    use ot_api::domain::PlanQueueKind;
    let (_dir, store) = store().await?;
    let running = store.create_loop(user_loop(plan(&store).await?)).await?;
    let run = run_of(&store, running.plan_id).await?;
    store.begin_loop_attempt(running.id, run).await?;
    // An agent's loop made first still waits behind the user's loops made after it.
    let agent = store
        .create_loop(child_loop(plan(&store).await?, running.id))
        .await?;
    let first = store.create_loop(user_loop(plan(&store).await?)).await?;
    let second = store.create_loop(user_loop(plan(&store).await?)).await?;
    for (looped, position) in [(&first, 1), (&second, 2), (&agent, 3)] {
        let queue = queued_of(&store, looped.plan_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("a waiting loop is queued"))?;
        assert_eq!(queue.kind, PlanQueueKind::Slot);
        assert_eq!(queue.loop_id, Some(looped.id));
        assert_eq!(queue.position, position);
    }
    // A running loop is no place in a queue; a paused one lets go of it, and the rest close up.
    assert_eq!(queued_of(&store, running.plan_id).await?, None);
    store.pause_loop(first.id).await?;
    assert_eq!(queued_of(&store, first.plan_id).await?, None);
    assert_eq!(
        queued_of(&store, second.plan_id).await?.map(|q| q.position),
        Some(1)
    );
    Ok(())
}

#[tokio::test]
async fn queued_chain_entries_are_numbered_in_chain_order_and_a_reorder_renumbers()
-> anyhow::Result<()> {
    use ot_api::domain::PlanQueueKind;
    let (_dir, store) = store().await?;
    let (a, b, c) = (
        plan(&store).await?,
        plan(&store).await?,
        plan(&store).await?,
    );
    let chain = store
        .create_chain(NewChain {
            name: "line".to_owned(),
            settings: ChainSettings {
                stack: false,
                ..ChainSettings::default()
            },
            plan_ids: vec![a, b, c],
            ..NewChain::default()
        })
        .await?;
    let id = chain.chain.id;
    let positions = |order: [PlanId; 3]| {
        let store = store.clone();
        async move {
            let mut out = Vec::new();
            for plan_id in order {
                let queue = queued_of(&store, plan_id).await?;
                if let Some(queue) = &queue {
                    assert_eq!(queue.kind, PlanQueueKind::Chain);
                    assert_eq!(queue.chain_id, Some(id));
                    assert_eq!(queue.loop_name.as_deref(), Some("line"));
                }
                out.push(queue.map(|q| q.position));
            }
            anyhow::Ok(out)
        }
    };
    assert_eq!(positions([a, b, c]).await?, [Some(1), Some(2), Some(3)]);
    store.chain_reorder(id, &[c, a, b]).await?;
    assert_eq!(positions([c, a, b]).await?, [Some(1), Some(2), Some(3)]);
    Ok(())
}
