//! The loop queue: ordering, the entry and queue state machines, what a restart leaves, stacking
//! and the change event.

use ot_api::domain::{
    LoopQueueRefusal, LoopQueueState, NewPlan, NewRepository, NewTask, OnFailure, Patch, PlanId,
    QueueCommand, QueueEntryState, RunId, RunStatus, TaskPatch, WorkStatus,
};
use ot_api::{Change, LoopQueue, LoopQueueSettingsPatch};
use ot_store::{INTERRUPTED_REASON, QueueEntryStart, Refusal, Store, StoreError};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn plan_in(store: &Store, title: &str, repository: Option<&str>) -> anyhow::Result<PlanId> {
    Ok(store
        .create_plan(NewPlan {
            title: title.to_owned(),
            author: "visormatt".to_owned(),
            category: "feature".to_owned(),
            repository_id: repository.map(str::to_owned),
            ..NewPlan::default()
        })
        .await?
        .id)
}

async fn plan(store: &Store, title: &str) -> anyhow::Result<PlanId> {
    plan_in(store, title, None).await
}

fn order(queue: &LoopQueue) -> Vec<PlanId> {
    queue
        .entries
        .iter()
        .map(|item| item.entry.plan_id)
        .collect()
}

fn states(queue: &LoopQueue) -> Vec<QueueEntryState> {
    queue.entries.iter().map(|item| item.entry.state).collect()
}

fn refusal(result: Result<LoopQueue, StoreError>) -> Option<LoopQueueRefusal> {
    match result {
        Err(StoreError::Refused(Refusal::LoopQueue(refusal))) => Some(refusal),
        _ => None,
    }
}

/// Start the queue and its first queued entry, as the runner will.
async fn begin_next(store: &Store) -> anyhow::Result<(PlanId, RunId)> {
    let queue = store.loop_queue().await?;
    let plan_id = queue
        .next_queued()
        .map(|item| item.entry.plan_id)
        .ok_or_else(|| anyhow::anyhow!("nothing queued"))?;
    let run = store
        .register_run(plan_id, "stub".to_owned(), None, None)
        .await?;
    store
        .loop_queue_begin_entry(
            plan_id,
            QueueEntryStart {
                run_id: run.id,
                branch: Some(format!("ot/{plan_id}")),
                base_branch: Some("main".to_owned()),
                base_plan_id: None,
            },
        )
        .await?;
    Ok((plan_id, run.id))
}

#[tokio::test]
async fn a_new_queue_is_idle_with_default_settings() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let queue = store.loop_queue().await?;
    assert_eq!(queue.state, LoopQueueState::Idle);
    assert!(queue.settings.stack);
    assert_eq!(queue.settings.on_failure, OnFailure::Stop);
    assert_eq!(queue.settings.driver, None);
    assert!(queue.entries.is_empty());
    Ok(())
}

#[tokio::test]
async fn plans_append_in_order_and_each_at_most_once() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (a, b, c) = (
        plan(&store, "a").await?,
        plan(&store, "b").await?,
        plan(&store, "c").await?,
    );
    let queue = store.loop_queue_add(&[a, b]).await?;
    assert_eq!(order(&queue), [a, b]);
    let queue = store.loop_queue_add(&[c]).await?;
    assert_eq!(order(&queue), [a, b, c]);
    assert!(
        queue
            .entries
            .windows(2)
            .all(|w| w[0].entry.position < w[1].entry.position)
    );

    // A plan already queued refuses the whole call: `c2` is not added either.
    let c2 = plan(&store, "c2").await?;
    assert_eq!(
        refusal(store.loop_queue_add(&[c2, a]).await),
        Some(LoopQueueRefusal::AlreadyQueued { plan_id: a })
    );
    assert_eq!(order(&store.loop_queue().await?), [a, b, c]);

    assert!(matches!(
        store.loop_queue_add(&[c2, c2]).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store.loop_queue_add(&[]).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store.loop_queue_add(&[PlanId::new_v7()]).await,
        Err(StoreError::NotFound("plan"))
    ));
    Ok(())
}

#[tokio::test]
async fn only_queued_entries_are_removed_or_reordered() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (a, b, c, d) = (
        plan(&store, "a").await?,
        plan(&store, "b").await?,
        plan(&store, "c").await?,
        plan(&store, "d").await?,
    );
    store.loop_queue_add(&[a, b, c, d]).await?;
    store.loop_queue_start().await?;
    let (running, _) = begin_next(&store).await?;
    assert_eq!(running, a);

    // The running entry can be neither removed nor reordered.
    assert_eq!(
        refusal(store.loop_queue_remove(a).await),
        Some(LoopQueueRefusal::NotQueued {
            plan_id: a,
            state: QueueEntryState::Running
        })
    );
    assert_eq!(
        refusal(store.loop_queue_reorder(&[a, d, c, b]).await),
        Some(LoopQueueRefusal::NotQueued {
            plan_id: a,
            state: QueueEntryState::Running
        })
    );

    // While it runs, queued entries reorder around it; it keeps its place.
    let queue = store.loop_queue_reorder(&[d, b, c]).await?;
    assert_eq!(order(&queue), [a, d, b, c]);
    assert_eq!(queue.state, LoopQueueState::Running);

    // A reorder must name every queued entry exactly once.
    assert!(matches!(
        store.loop_queue_reorder(&[d, b]).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store.loop_queue_reorder(&[d, b, b]).await,
        Err(StoreError::Invalid(_))
    ));

    // ...and add and remove while it runs.
    let e = plan(&store, "e").await?;
    store.loop_queue_add(&[e]).await?;
    let queue = store.loop_queue_remove(b).await?;
    assert_eq!(order(&queue), [a, d, c, e]);
    assert!(matches!(
        store.loop_queue_remove(b).await,
        Err(StoreError::NotFound(_))
    ));

    // A finished entry stays put too.
    store
        .loop_queue_finish_entry(a, QueueEntryState::Done, None)
        .await?;
    assert_eq!(
        refusal(store.loop_queue_remove(a).await),
        Some(LoopQueueRefusal::NotQueued {
            plan_id: a,
            state: QueueEntryState::Done
        })
    );
    let queue = store.loop_queue_reorder(&[e, c, d]).await?;
    assert_eq!(order(&queue), [a, e, c, d]);
    Ok(())
}

#[tokio::test]
async fn the_queue_moves_through_its_states() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    assert_eq!(
        refusal(store.loop_queue_start().await),
        Some(LoopQueueRefusal::NothingQueued)
    );
    assert_eq!(
        refusal(store.loop_queue_pause().await),
        Some(LoopQueueRefusal::IllegalTransition {
            from: LoopQueueState::Idle,
            command: QueueCommand::Pause
        })
    );
    assert_eq!(
        refusal(store.loop_queue_stop().await),
        Some(LoopQueueRefusal::IllegalTransition {
            from: LoopQueueState::Idle,
            command: QueueCommand::Stop
        })
    );

    let (a, b) = (plan(&store, "a").await?, plan(&store, "b").await?);
    store.loop_queue_add(&[a, b]).await?;

    // An entry starts only while the queue runs.
    let run = store.register_run(a, "stub".to_owned(), None, None).await?;
    let start = QueueEntryStart {
        run_id: run.id,
        branch: None,
        base_branch: None,
        base_plan_id: None,
    };
    assert_eq!(
        refusal(store.loop_queue_begin_entry(a, start.clone()).await),
        Some(LoopQueueRefusal::QueueNotRunning {
            state: LoopQueueState::Idle
        })
    );

    assert_eq!(
        store.loop_queue_start().await?.state,
        LoopQueueState::Running
    );
    // Starting again changes nothing.
    assert_eq!(
        store.loop_queue_start().await?.state,
        LoopQueueState::Running
    );
    store.loop_queue_begin_entry(a, start).await?;
    // One entry runs at a time.
    let run_b = store.register_run(b, "stub".to_owned(), None, None).await?;
    assert_eq!(
        refusal(
            store
                .loop_queue_begin_entry(
                    b,
                    QueueEntryStart {
                        run_id: run_b.id,
                        branch: None,
                        base_branch: None,
                        base_plan_id: None,
                    }
                )
                .await
        ),
        Some(LoopQueueRefusal::AnotherRunning { plan_id: a })
    );

    // Pause after the current plan: PAUSING until the runner halts at the boundary.
    assert_eq!(
        store.loop_queue_pause().await?.state,
        LoopQueueState::Pausing
    );
    store
        .loop_queue_finish_entry(a, QueueEntryState::Done, None)
        .await?;
    assert_eq!(store.loop_queue_halt().await?.state, LoopQueueState::Paused);
    assert_eq!(
        store.loop_queue_pause().await?.state,
        LoopQueueState::Paused
    );

    // Resume, then stop mid-entry: the stop is recorded for the runner, and a start waits for it.
    store.loop_queue_start().await?;
    let (b_running, _) = begin_next(&store).await?;
    assert_eq!(b_running, b);
    let stopped = store.loop_queue_stop().await?;
    assert_eq!(stopped.state, LoopQueueState::Stopped);
    assert!(stopped.stop_requested_at.is_some());
    assert_eq!(
        refusal(store.loop_queue_start().await),
        Some(LoopQueueRefusal::StopPending { plan_id: b })
    );
    let settled = store
        .loop_queue_finish_entry(b, QueueEntryState::Failed, Some("stopped"))
        .await?;
    assert_eq!(settled.stop_requested_at, None);
    assert_eq!(
        states(&settled),
        [QueueEntryState::Done, QueueEntryState::Failed]
    );
    assert_eq!(
        settled.entries[1].entry.failure_reason.as_deref(),
        Some("stopped")
    );

    // Nothing queued now: start is refused until the failed plan is retried.
    assert_eq!(
        refusal(store.loop_queue_start().await),
        Some(LoopQueueRefusal::NothingQueued)
    );
    let retried = store.loop_queue_retry(b).await?;
    assert_eq!(retried.entries[1].entry.state, QueueEntryState::Queued);
    assert_eq!(retried.entries[1].entry.run_id, None);
    assert_eq!(retried.entries[1].entry.failure_reason, None);
    store.loop_queue_start().await?;
    assert_eq!(store.loop_queue_drain().await?.state, LoopQueueState::Idle);
    assert_eq!(
        refusal(store.loop_queue_halt().await),
        Some(LoopQueueRefusal::IllegalTransition {
            from: LoopQueueState::Idle,
            command: QueueCommand::Halt
        })
    );
    Ok(())
}

#[tokio::test]
async fn entries_move_only_along_legal_transitions() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (a, b) = (plan(&store, "a").await?, plan(&store, "b").await?);
    store.loop_queue_add(&[a, b]).await?;
    store.loop_queue_start().await?;

    // Queued cannot finish as done or failed, only be skipped.
    assert_eq!(
        refusal(
            store
                .loop_queue_finish_entry(b, QueueEntryState::Done, None)
                .await
        ),
        Some(LoopQueueRefusal::IllegalEntryTransition {
            plan_id: b,
            from: QueueEntryState::Queued,
            to: QueueEntryState::Done
        })
    );
    let skipped = store
        .loop_queue_finish_entry(b, QueueEntryState::Skipped, Some("nothing to run"))
        .await?;
    assert_eq!(skipped.entries[1].entry.state, QueueEntryState::Skipped);

    begin_next(&store).await?;
    store
        .loop_queue_set_entry_pr(a, None, Some(7), Some("https://github.com/o/r/pull/7"))
        .await?;
    let done = store
        .loop_queue_finish_entry(a, QueueEntryState::Done, None)
        .await?;
    let entry = &done.entries[0].entry;
    assert_eq!(entry.pr_number, Some(7));
    assert_eq!(entry.branch.as_deref(), Some(format!("ot/{a}").as_str()));
    assert_eq!(entry.base_branch.as_deref(), Some("main"));
    assert!(entry.started_at.is_some() && entry.finished_at.is_some());

    // Done is final.
    assert_eq!(
        refusal(store.loop_queue_retry(a).await),
        Some(LoopQueueRefusal::IllegalEntryTransition {
            plan_id: a,
            from: QueueEntryState::Done,
            to: QueueEntryState::Queued
        })
    );
    assert!(matches!(
        store
            .loop_queue_finish_entry(a, QueueEntryState::Queued, None)
            .await,
        Err(StoreError::Invalid(_))
    ));

    // Clearing finished entries frees their plans to be queued again.
    let cleared = store.loop_queue_clear_finished().await?;
    assert!(cleared.entries.is_empty());
    assert_eq!(order(&store.loop_queue_add(&[a]).await?), [a]);
    Ok(())
}

#[tokio::test]
async fn the_queue_survives_a_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("otd.db");
    let (a, b) = {
        let store = Store::open(&path).await?;
        let (a, b) = (plan(&store, "a").await?, plan(&store, "b").await?);
        store.loop_queue_add(&[b, a]).await?;
        store
            .loop_queue_update_settings(LoopQueueSettingsPatch {
                stack: Some(false),
                on_failure: Some(OnFailure::Skip),
                model: Patch::Set("claude-opus-5-5".to_owned()),
                ..LoopQueueSettingsPatch::default()
            })
            .await?;
        store.loop_queue_start().await?;
        store.loop_queue_pause().await?;
        store.pool().close().await;
        (a, b)
    };
    let store = Store::open(&path).await?;
    let queue = store.loop_queue().await?;
    assert_eq!(queue.state, LoopQueueState::Pausing);
    assert_eq!(order(&queue), [b, a]);
    assert!(!queue.settings.stack);
    assert_eq!(queue.settings.on_failure, OnFailure::Skip);
    assert_eq!(queue.settings.model.as_deref(), Some("claude-opus-5-5"));
    Ok(())
}

#[tokio::test]
async fn a_restart_mid_loop_leaves_the_queue_paused_and_the_entry_interrupted() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    let (a, b) = (plan(&store, "a").await?, plan(&store, "b").await?);
    store.loop_queue_add(&[a, b]).await?;

    // Not mid-loop: nothing changes.
    let (interrupted, queue) = store.loop_queue_mark_interrupted().await?;
    assert_eq!(interrupted, None);
    assert_eq!(queue.state, LoopQueueState::Idle);

    store.loop_queue_start().await?;
    let (running, run_id) = begin_next(&store).await?;
    store.loop_queue_stop().await?;
    let (interrupted, queue) = store.loop_queue_mark_interrupted().await?;
    assert_eq!(interrupted, Some(running));
    // A pending stop is settled by the restart; the queue stays stopped.
    assert_eq!(queue.state, LoopQueueState::Stopped);
    assert_eq!(queue.stop_requested_at, None);

    let entry = &queue.entries[0].entry;
    assert_eq!(entry.state, QueueEntryState::Failed);
    assert_eq!(entry.failure_reason.as_deref(), Some(INTERRUPTED_REASON));
    assert!(entry.interrupted_at.is_some());
    assert_eq!(entry.run_id, Some(run_id));
    assert_eq!(queue.entries[1].entry.state, QueueEntryState::Queued);

    // From RUNNING it becomes PAUSED.
    store.loop_queue_start().await?;
    let (running, _) = begin_next(&store).await?;
    assert_eq!(running, b);
    let (interrupted, queue) = store.loop_queue_mark_interrupted().await?;
    assert_eq!(interrupted, Some(b));
    assert_eq!(queue.state, LoopQueueState::Paused);
    assert_eq!(queue.running().map(|item| item.entry.plan_id), None);
    Ok(())
}

#[tokio::test]
async fn the_read_joins_plan_tasks_and_run() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let a = plan(&store, "Loop queue").await?;
    let mut tasks = Vec::new();
    for title in ["one", "two", "three"] {
        tasks.push(store.create_task(NewTask::new(a, title)).await?.id);
    }
    store
        .update_task(
            tasks[0],
            TaskPatch {
                status: Some(WorkStatus::Completed),
                ..TaskPatch::default()
            },
        )
        .await?;
    store.loop_queue_add(&[a]).await?;
    store.loop_queue_start().await?;
    let (_, run_id) = begin_next(&store).await?;
    let queue = store.loop_queue().await?;
    let item = &queue.entries[0];
    assert_eq!(item.title, "Loop queue");
    assert_eq!(item.category, "feature");
    assert_eq!(item.plan_status, WorkStatus::Pending);
    assert_eq!((item.tasks_done, item.tasks_total), (1, 3));
    assert_eq!(item.entry.run_id, Some(run_id));
    assert_eq!(item.run_status, Some(RunStatus::InProgress));
    assert_eq!(item.repository_id, None);
    assert_eq!(item.stacks_on, None);

    // Deleting a plan takes its entry with it.
    store
        .loop_queue_finish_entry(a, QueueEntryState::Done, None)
        .await?;
    store.delete_plan(a).await?;
    assert!(store.loop_queue().await?.entries.is_empty());
    Ok(())
}

#[tokio::test]
async fn entries_stack_on_the_last_completed_plan_in_their_repository() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let other = store
        .register_repository(NewRepository {
            name: "web".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let repo_id = repo.id.to_string();
    let other_id = other.id.to_string();
    let a = plan_in(&store, "a", Some(&repo_id)).await?;
    let b = plan_in(&store, "b", Some(&repo_id)).await?;
    let w = plan_in(&store, "w", Some(&other_id)).await?;
    let c = plan_in(&store, "c", Some(&repo_id)).await?;
    let loose = plan(&store, "loose").await?;
    let queue = store.loop_queue_add(&[a, b, w, c, loose]).await?;
    let stacks: Vec<Option<PlanId>> = queue.entries.iter().map(|i| i.stacks_on).collect();
    assert_eq!(stacks, [None, Some(a), None, Some(b), None]);
    assert_eq!(queue.entries[0].repository_id, Some(repo.id));
    assert_eq!(queue.entries[4].repository_id, None);

    // A failed plan is never stacked on: c now stacks on a.
    store.loop_queue_start().await?;
    begin_next(&store).await?;
    store
        .loop_queue_finish_entry(a, QueueEntryState::Done, None)
        .await?;
    begin_next(&store).await?;
    let queue = store
        .loop_queue_finish_entry(b, QueueEntryState::Failed, Some("tests failed"))
        .await?;
    let stacks: Vec<Option<PlanId>> = queue.entries.iter().map(|i| i.stacks_on).collect();
    // a and b started from the default branch (their recorded base); c predicts a.
    assert_eq!(stacks, [None, None, None, Some(a), None]);

    // With stacking off, nothing stacks.
    let queue = store
        .loop_queue_update_settings(LoopQueueSettingsPatch {
            stack: Some(false),
            ..LoopQueueSettingsPatch::default()
        })
        .await?;
    assert!(queue.entries.iter().all(|i| i.stacks_on.is_none()));
    Ok(())
}

#[tokio::test]
async fn settings_patch_keeps_sets_and_clears() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let queue = store
        .loop_queue_update_settings(LoopQueueSettingsPatch {
            driver: Patch::Set("codex".to_owned()),
            effort: Patch::Set("high".to_owned()),
            ..LoopQueueSettingsPatch::default()
        })
        .await?;
    assert_eq!(queue.settings.driver.as_deref(), Some("codex"));
    assert_eq!(queue.settings.effort.as_deref(), Some("high"));
    assert!(queue.settings.stack);
    let queue = store
        .loop_queue_update_settings(LoopQueueSettingsPatch {
            effort: Patch::Clear,
            ..LoopQueueSettingsPatch::default()
        })
        .await?;
    assert_eq!(queue.settings.driver.as_deref(), Some("codex"));
    assert_eq!(queue.settings.effort, None);
    assert!(matches!(
        store
            .loop_queue_update_settings(LoopQueueSettingsPatch {
                model: Patch::Set("  ".to_owned()),
                ..LoopQueueSettingsPatch::default()
            })
            .await,
        Err(StoreError::Invalid(_))
    ));
    Ok(())
}

#[tokio::test]
async fn every_change_is_announced_and_replayable() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mut changes = store.subscribe_changes();
    let a = plan(&store, "a").await?;
    store.loop_queue_add(&[a]).await?;
    let heard = changes.recv().await?;
    assert_eq!(heard.change, Change::LoopQueueChanged);
    // A repeat that changes nothing is not announced.
    store.loop_queue_start().await?;
    store.loop_queue_start().await?;
    let replayed: Vec<Change> = store
        .changes_after(0, 100)
        .await?
        .into_iter()
        .map(|event| event.change)
        .collect();
    assert_eq!(
        replayed,
        [Change::LoopQueueChanged, Change::LoopQueueChanged]
    );
    Ok(())
}
