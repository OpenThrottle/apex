//! The rest of the planning model against a real SQLite file: the logic that lives in SQL.

use ot_api::domain::{
    MessageKind, MessageStatus, NewPlan, NewRepository, NewTask, Patch, Plan, PlanId, PlanPatch,
    RunId, RunStatus, Task, TaskId, TaskPatch, WorkStatus,
};
use ot_store::{Store, StoreError};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn plan_with_tasks(store: &Store, tasks: usize) -> anyhow::Result<(Plan, Vec<Task>)> {
    let plan = store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let mut created = Vec::new();
    for n in 0..tasks {
        created.push(
            store
                .create_task(NewTask::new(plan.id, format!("task {n}")))
                .await?,
        );
    }
    Ok((plan, created))
}

fn completed() -> PlanPatch {
    PlanPatch {
        status: Some(WorkStatus::Completed),
        ..PlanPatch::default()
    }
}

#[tokio::test]
async fn the_v1_fields_round_trip_and_patch() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = store
        .register_repository(NewRepository {
            name: "repo-1".to_owned(),
            ..NewRepository::default()
        })
        .await?
        .id
        .to_string();
    let plan = store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            assignee: Some("visormatt".to_owned()),
            run_config: Some(serde_json::json!({ "version": 1 })),
            job_run_hooks: Some(serde_json::json!({ "hooks": [] })),
            repository_id: Some(repo.clone()),
            ..NewPlan::default()
        })
        .await?;
    assert_eq!(store.get_plan(plan.id).await?, Some(plan.clone()));
    assert_eq!(plan.run_config, Some(serde_json::json!({ "version": 1 })));

    let plan = store
        .update_plan(
            plan.id,
            PlanPatch {
                assignee: Patch::Clear,
                run_config: Patch::Set(serde_json::json!({ "version": 2 })),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(plan.assignee, None);
    assert_eq!(plan.run_config, Some(serde_json::json!({ "version": 2 })));
    assert_eq!(plan.repository_id.as_deref(), Some(repo.as_str()), "kept");

    let parent = store.create_task(NewTask::new(plan.id, "parent")).await?;
    let child = store
        .create_task(NewTask {
            assignee: Some("visormatt".to_owned()),
            requirements: vec!["it builds".into(), "it ships".into()],
            wave: Some(2),
            parent_task_id: Some(parent.id),
            skill_slug: Some("ot-plans".to_owned()),
            ..NewTask::new(plan.id, "child")
        })
        .await?;
    assert_eq!(store.get_task(child.id).await?, Some(child.clone()));
    assert_eq!(child.requirements, ["it builds", "it ships"]);
    assert!(parent.requirements.is_empty());

    let child = store
        .update_task(
            child.id,
            TaskPatch {
                requirements: Some(vec![
                    "only one".into(),
                    serde_json::json!({ "kind": "post", "postOn": "2026-12-01", "ids": [] }),
                ]),
                wave: Patch::Clear,
                skill_slug: Patch::Clear,
                ..TaskPatch::default()
            },
        )
        .await?;
    // Any JSON value is kept as given (v1 stored structured items here), and reads back.
    assert_eq!(
        child.requirements,
        [
            serde_json::json!("only one"),
            serde_json::json!({ "kind": "post", "postOn": "2026-12-01", "ids": [] }),
        ]
    );
    assert_eq!(store.get_task(child.id).await?, Some(child.clone()));
    assert_eq!(
        store.list_tasks(plan.id).await?.len(),
        2,
        "the plan's task list still loads"
    );
    assert_eq!((child.wave, child.skill_slug), (None, None));
    assert_eq!(child.parent_task_id, Some(parent.id), "kept");

    // Deleting the parent orphans the child; it does not delete it.
    store.delete_task(parent.id).await?;
    assert_eq!(
        store.get_task(child.id).await?.map(|t| t.parent_task_id),
        Some(None)
    );
    Ok(())
}

#[tokio::test]
async fn a_parent_must_be_another_task_of_the_same_plan() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (plan, tasks) = plan_with_tasks(&store, 1).await?;
    let (_, elsewhere) = plan_with_tasks(&store, 1).await?;

    let cross = store
        .create_task(NewTask {
            parent_task_id: Some(elsewhere[0].id),
            ..NewTask::new(plan.id, "x")
        })
        .await;
    assert!(matches!(cross, Err(StoreError::Invalid(_))), "{cross:?}");
    let missing = store
        .create_task(NewTask {
            parent_task_id: Some(TaskId::new_v7()),
            ..NewTask::new(plan.id, "x")
        })
        .await;
    assert!(
        matches!(missing, Err(StoreError::NotFound(_))),
        "{missing:?}"
    );
    let own = store
        .update_task(
            tasks[0].id,
            TaskPatch {
                parent_task_id: Patch::Set(tasks[0].id),
                ..TaskPatch::default()
            },
        )
        .await;
    assert!(matches!(own, Err(StoreError::Invalid(_))), "{own:?}");
    Ok(())
}

#[tokio::test]
async fn reorder_rewrites_sort_order_a_thousand_apart_in_one_go() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (plan, tasks) = plan_with_tasks(&store, 4).await?;
    let ids: Vec<TaskId> = tasks.iter().map(|t| t.id).collect();
    let wanted = vec![ids[2], ids[0], ids[3], ids[1]];

    let reordered = store.reorder_tasks(plan.id, &wanted).await?;
    assert_eq!(reordered.iter().map(|t| t.id).collect::<Vec<_>>(), wanted);
    assert_eq!(
        reordered.iter().map(|t| t.sort_order).collect::<Vec<_>>(),
        [1000, 2000, 3000, 4000]
    );
    assert_eq!(store.list_tasks(plan.id).await?, reordered);

    // A short list, a repeat, a stranger: all refused, and nothing moves.
    let (_, elsewhere) = plan_with_tasks(&store, 1).await?;
    for bad in [
        wanted[..3].to_vec(),
        vec![wanted[0], wanted[0], wanted[1], wanted[2], wanted[3]],
        vec![wanted[0], wanted[1], wanted[2], elsewhere[0].id],
    ] {
        let result = store.reorder_tasks(plan.id, &bad).await;
        assert!(matches!(result, Err(StoreError::Invalid(_))), "{result:?}");
    }
    assert_eq!(store.list_tasks(plan.id).await?, reordered);

    let none = store.reorder_tasks(PlanId::new_v7(), &[]).await;
    assert!(
        matches!(none, Err(StoreError::NotFound("plan"))),
        "{none:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_plan_is_not_completed_while_a_task_is_unresolved() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (plan, tasks) = plan_with_tasks(&store, 1).await?;
    let task = tasks[0].id;

    for open in [
        WorkStatus::Pending,
        WorkStatus::Blocked,
        WorkStatus::InProgress,
        WorkStatus::Queued,
    ] {
        store.update_task(task, TaskPatch::status(open)).await?;
        let refused = store.update_plan(plan.id, completed()).await;
        assert!(
            matches!(refused, Err(StoreError::Invalid(_))),
            "{open}: {refused:?}"
        );
        assert_eq!(
            store.get_plan(plan.id).await?.map(|p| p.status),
            Some(WorkStatus::Pending),
            "{open}: the refusal changed nothing"
        );
    }

    // Anything else is fine: resolved tasks, and a parked BACKLOG one.
    for settled in [
        WorkStatus::Completed,
        WorkStatus::Canceled,
        WorkStatus::Skipped,
        WorkStatus::Promoted,
        WorkStatus::Backlog,
    ] {
        store.update_task(task, TaskPatch::status(settled)).await?;
        let done = store.update_plan(plan.id, completed()).await?;
        assert_eq!(done.status, WorkStatus::Completed, "{settled}");
        assert!(done.completed_at.is_some());
        store
            .update_plan(
                plan.id,
                PlanPatch {
                    status: Some(WorkStatus::InProgress),
                    ..PlanPatch::default()
                },
            )
            .await?;
    }

    // Other edits to a plan with open tasks are not guarded.
    store
        .update_task(task, TaskPatch::status(WorkStatus::Pending))
        .await?;
    store
        .update_plan(
            plan.id,
            PlanPatch {
                title: Some("renamed".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    let missing = store.update_plan(PlanId::new_v7(), completed()).await;
    assert!(
        matches!(missing, Err(StoreError::NotFound("plan"))),
        "{missing:?}"
    );
    Ok(())
}

#[tokio::test]
async fn deleting_a_plan_takes_everything_that_belongs_to_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (plan, tasks) = plan_with_tasks(&store, 2).await?;
    let run = store
        .register_run(plan.id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    store.begin_task_session(plan.id, tasks[0].id, None).await?;
    store
        .append_output(plan.id, Some(tasks[0].id), None, "hi")
        .await?;
    store
        .post_message(plan.id, MessageKind::Steer, "hey")
        .await?;

    store.delete_plan(plan.id).await?;
    assert_eq!(store.get_plan(plan.id).await?, None);
    assert_eq!(store.get_task(tasks[0].id).await?, None);
    assert_eq!(store.get_run(run.id).await?, None);
    assert!(store.list_sessions(plan.id).await?.is_empty());
    assert!(store.list_output(plan.id, 0, None, 10).await?.is_empty());
    assert!(store.claim_messages(plan.id, None, None).await?.is_empty());
    let again = store.delete_plan(plan.id).await;
    assert!(
        matches!(again, Err(StoreError::NotFound("plan"))),
        "{again:?}"
    );
    let gone = store.delete_task(tasks[1].id).await;
    assert!(
        matches!(gone, Err(StoreError::NotFound("task"))),
        "{gone:?}"
    );
    Ok(())
}

#[tokio::test]
async fn settling_a_run_twice_changes_nothing_the_second_time() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (plan, _) = plan_with_tasks(&store, 0).await?;
    let run = store
        .register_run(plan.id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    assert_eq!(run.status, RunStatus::InProgress);
    assert!(run.last_heartbeat_at.is_some());

    let first = store
        .settle_run(
            run.id,
            RunStatus::Completed,
            Some("abc123"),
            Some(7),
            None,
            Some("ok"),
        )
        .await?;
    assert_eq!(first.status, RunStatus::Completed);
    assert!(first.settled_at.is_some());
    assert_eq!(
        (first.head_sha.as_deref(), first.pr_number),
        (Some("abc123"), Some(7))
    );

    let second = store
        .settle_run(
            run.id,
            RunStatus::Failed,
            Some("zzz"),
            Some(9),
            None,
            Some("late"),
        )
        .await?;
    assert_eq!(second, first, "the second settle is a no-op");

    // A settled run ignores heartbeats and cancel requests, too.
    assert_eq!(store.heartbeat_run(run.id).await?, first);
    assert_eq!(store.request_run_cancel(run.id).await?, first);

    let open = store
        .settle_run(run.id, RunStatus::InProgress, None, None, None, None)
        .await;
    assert!(matches!(open, Err(StoreError::Invalid(_))), "{open:?}");
    let missing = store
        .settle_run(
            RunId::new_v7(),
            RunStatus::Completed,
            None,
            None,
            None,
            None,
        )
        .await;
    assert!(
        matches!(missing, Err(StoreError::NotFound("run"))),
        "{missing:?}"
    );
    Ok(())
}

#[tokio::test]
async fn racing_settles_have_one_winner() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (plan, _) = plan_with_tasks(&store, 0).await?;
    let run = store
        .register_run(plan.id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    let attempts = [
        RunStatus::Completed,
        RunStatus::Failed,
        RunStatus::Cancelled,
        RunStatus::Stale,
    ];
    let mut set = tokio::task::JoinSet::new();
    for status in attempts {
        let store = store.clone();
        set.spawn(async move {
            store
                .settle_run(run.id, status, None, None, None, None)
                .await
        });
    }
    let mut seen = Vec::new();
    while let Some(done) = set.join_next().await {
        seen.push(done??.status);
    }
    // Every caller sees the same settled status: the winner's.
    assert!(seen.windows(2).all(|pair| pair[0] == pair[1]), "{seen:?}");
    assert_eq!(
        store.get_run(run.id).await?.map(|r| r.status),
        Some(seen[0])
    );
    Ok(())
}

#[tokio::test]
async fn runs_list_newest_first_and_cancel_keeps_the_first_request() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (plan, _) = plan_with_tasks(&store, 0).await?;
    let a = store
        .register_run(plan.id, "claude".to_owned(), "m".to_owned(), "a".to_owned())
        .await?;
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    let b = store
        .register_run(plan.id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    let ids: Vec<_> = store
        .list_runs(plan.id)
        .await?
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, [b.id, a.id]);

    let first = store.request_run_cancel(a.id).await?;
    let stamp = first.cancel_requested_at;
    assert!(stamp.is_some());
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    assert_eq!(
        store.request_run_cancel(a.id).await?.cancel_requested_at,
        stamp
    );

    let with_path = store.set_run_checkout(a.id, "/tmp/work").await?;
    assert_eq!(with_path.checkout.as_deref(), Some("/tmp/work"));
    Ok(())
}

#[tokio::test]
async fn beginning_a_task_ends_the_open_session_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (plan, tasks) = plan_with_tasks(&store, 2).await?;
    let (other, other_tasks) = plan_with_tasks(&store, 1).await?;

    let first = store
        .begin_task_session(plan.id, tasks[0].id, Some("opus"))
        .await?;
    assert_eq!(first.ended_at, None);
    let elsewhere = store
        .begin_task_session(other.id, other_tasks[0].id, None)
        .await?;
    let second = store.begin_task_session(plan.id, tasks[1].id, None).await?;

    let sessions = store.list_sessions(plan.id).await?;
    assert_eq!(
        sessions.iter().map(|s| s.id).collect::<Vec<_>>(),
        [first.id, second.id]
    );
    assert!(sessions[0].ended_at.is_some(), "the first one was ended");
    assert_eq!(sessions[1].ended_at, None);
    assert_eq!(sessions[0].model.as_deref(), Some("opus"));
    assert_eq!(
        store.list_sessions(other.id).await?,
        [elsewhere],
        "another plan's session is untouched"
    );

    let ended = store.end_session(second.id).await?;
    assert!(ended.ended_at.is_some());
    assert_eq!(
        store.end_session(second.id).await?,
        ended,
        "ending twice is a no-op"
    );

    // A task of another plan is refused.
    let stranger = store
        .begin_task_session(plan.id, other_tasks[0].id, None)
        .await;
    assert!(
        matches!(stranger, Err(StoreError::NotFound("task"))),
        "{stranger:?}"
    );
    Ok(())
}

#[tokio::test]
async fn output_pages_by_cursor_and_deletes_by_chunk_or_task() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (plan, tasks) = plan_with_tasks(&store, 2).await?;
    let (other, _) = plan_with_tasks(&store, 0).await?;
    let a = store
        .append_output(plan.id, None, None, "plan-level")
        .await?;
    let b = store
        .append_output(plan.id, Some(tasks[0].id), Some(1), "t0 i1")
        .await?;
    let c = store
        .append_output(plan.id, Some(tasks[1].id), None, "t1")
        .await?;
    let d = store
        .append_output(plan.id, Some(tasks[0].id), Some(2), "t0 i2")
        .await?;
    store
        .append_output(other.id, None, None, "someone else's")
        .await?;
    assert!(a.id < b.id && b.id < c.id && c.id < d.id);
    assert_eq!((b.iteration, b.task_id), (Some(1), Some(tasks[0].id)));

    let all = store.list_output(plan.id, 0, None, 100).await?;
    assert_eq!(
        all.iter().map(|c| c.id).collect::<Vec<_>>(),
        [a.id, b.id, c.id, d.id]
    );
    let after = store.list_output(plan.id, b.id, None, 100).await?;
    assert_eq!(after.iter().map(|c| c.id).collect::<Vec<_>>(), [c.id, d.id]);
    let for_task = store
        .list_output(plan.id, 0, Some(tasks[0].id), 100)
        .await?;
    assert_eq!(
        for_task.iter().map(|c| c.id).collect::<Vec<_>>(),
        [b.id, d.id]
    );
    let page = store.list_output(plan.id, 0, None, 2).await?;
    assert_eq!(page.len(), 2);

    // The cursor never goes backwards, even after the newest chunk is deleted.
    assert_eq!(store.delete_output(plan.id, Some(d.id), None).await?, 1);
    let e = store.append_output(plan.id, None, None, "e").await?;
    assert!(e.id > d.id);

    // A chunk filter and a task filter must both match.
    assert_eq!(
        store
            .delete_output(plan.id, Some(c.id), Some(tasks[0].id))
            .await?,
        0
    );
    assert_eq!(
        store
            .delete_output(plan.id, None, Some(tasks[0].id))
            .await?,
        1
    );
    assert_eq!(store.delete_output(plan.id, None, None).await?, 3);
    assert_eq!(store.list_output(other.id, 0, None, 10).await?.len(), 1);

    let stranger = store
        .append_output(plan.id, Some(TaskId::new_v7()), None, "x")
        .await;
    assert!(
        matches!(stranger, Err(StoreError::NotFound("task"))),
        "{stranger:?}"
    );
    let ghost = store.append_output(PlanId::new_v7(), None, None, "x").await;
    assert!(
        matches!(ghost, Err(StoreError::NotFound("plan"))),
        "{ghost:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_claim_delivers_steers_first_then_oldest_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (plan, tasks) = plan_with_tasks(&store, 1).await?;
    let (other, _) = plan_with_tasks(&store, 0).await?;
    let run = store
        .register_run(plan.id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    for (kind, body) in [
        (MessageKind::Queue, "q1"),
        (MessageKind::Steer, "s1"),
        (MessageKind::Queue, "q2"),
        (MessageKind::Steer, "s2"),
    ] {
        store.post_message(plan.id, kind, body).await?;
    }
    store
        .post_message(other.id, MessageKind::Steer, "not mine")
        .await?;

    let claimed = store
        .claim_messages(plan.id, Some(run.id), Some(tasks[0].id))
        .await?;
    let bodies: Vec<_> = claimed.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(bodies, ["s1", "s2", "q1", "q2"]);
    assert!(claimed.iter().all(|m| {
        m.status == MessageStatus::Delivered
            && m.delivered_to_run_id == Some(run.id)
            && m.delivered_to_task_id == Some(tasks[0].id)
            && m.delivered_at.is_some()
    }));

    assert!(
        store.claim_messages(plan.id, None, None).await?.is_empty(),
        "nothing left"
    );
    assert_eq!(store.claim_messages(other.id, None, None).await?.len(), 1);

    // A message left pending goes to whichever claim comes next, run or no run.
    store
        .post_message(plan.id, MessageKind::Queue, "later")
        .await?;
    let later = store.claim_messages(plan.id, None, None).await?;
    assert_eq!(later.len(), 1);
    assert_eq!(
        (later[0].delivered_to_run_id, later[0].delivered_to_task_id),
        (None, None)
    );

    let ghost = store
        .claim_messages(plan.id, Some(RunId::new_v7()), None)
        .await;
    assert!(
        matches!(ghost, Err(StoreError::NotFound("run"))),
        "{ghost:?}"
    );
    Ok(())
}

#[tokio::test]
async fn racing_claims_deliver_every_message_exactly_once() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (plan, _) = plan_with_tasks(&store, 0).await?;
    const MESSAGES: usize = 40;
    for n in 0..MESSAGES {
        let kind = if n % 3 == 0 {
            MessageKind::Steer
        } else {
            MessageKind::Queue
        };
        store.post_message(plan.id, kind, &format!("m{n}")).await?;
    }

    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let store = store.clone();
        let plan_id = plan.id;
        set.spawn(async move { store.claim_messages(plan_id, None, None).await });
    }
    let mut delivered = Vec::new();
    while let Some(done) = set.join_next().await {
        delivered.extend(done??.into_iter().map(|m| m.id));
    }
    assert_eq!(delivered.len(), MESSAGES, "every message arrived");
    delivered.sort();
    delivered.dedup();
    assert_eq!(delivered.len(), MESSAGES, "and none arrived twice");
    Ok(())
}

#[tokio::test]
async fn a_run_lists_the_models_its_task_sessions_ran_once_each_in_first_use_order()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (plan, tasks) = plan_with_tasks(&store, 5).await?;
    let tick = || tokio::time::sleep(std::time::Duration::from_millis(3));

    // A session before the run is another run's.
    store
        .begin_task_session(plan.id, tasks[0].id, Some("before"))
        .await?;
    tick().await;
    let run = store
        .register_run(plan.id, "claude".to_owned(), None::<String>, None::<String>)
        .await?;
    assert_eq!(run.session_models, Vec::<String>::new());
    assert_eq!(
        run.model_label(),
        None,
        "nothing pinned and nothing ran yet"
    );

    for (task, model) in tasks[1..].iter().zip([
        Some("claude-sonnet-5-5"),
        Some("claude-opus-5-5"),
        Some("claude-sonnet-5-5"),
        None,
    ]) {
        tick().await;
        store.begin_task_session(plan.id, task.id, model).await?;
    }
    let read = store.get_run(run.id).await?.expect("the run");
    assert_eq!(
        read.session_models,
        ["claude-sonnet-5-5", "claude-opus-5-5"]
    );
    assert_eq!(
        read.model_label().as_deref(),
        Some("claude-sonnet-5-5, claude-opus-5-5")
    );
    assert_eq!(
        store.list_runs(plan.id).await?[0].session_models,
        read.session_models
    );

    // Once settled, a later session is not the run's.
    tick().await;
    store
        .settle_run(run.id, RunStatus::Completed, None, None, None, None)
        .await?;
    tick().await;
    store
        .begin_task_session(plan.id, tasks[0].id, Some("after"))
        .await?;
    let settled = store.get_run(run.id).await?.expect("the run");
    assert_eq!(settled.session_models, read.session_models);

    // A pinned model is what the run shows, whatever its sessions say.
    let pinned = store
        .register_run(
            plan.id,
            "codex".to_owned(),
            "gpt-6-luna".to_owned(),
            None::<String>,
        )
        .await?;
    assert_eq!(pinned.model_label().as_deref(), Some("gpt-6-luna"));
    Ok(())
}
