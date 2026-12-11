//! The stale-run sweep, the parent-cycle check and the message list against a real SQLite file.

use std::time::Duration;

use ot_api::domain::{
    JobId, MessageKind, MessageStatus, NewPlan, NewTask, Patch, Plan, PlanId, PlanRun, RunId,
    RunStatus, Task, TaskPatch,
};
use ot_store::{NewRun, Store, StoreError};

const TIMEOUT: Duration = Duration::from_secs(60);

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn plan(store: &Store) -> anyhow::Result<Plan> {
    Ok(store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        })
        .await?)
}

/// A run backed by a job row in `job_status`, whose lease (if running) ends `lease_ms` from now.
async fn job_run(
    store: &Store,
    plan_id: PlanId,
    job_status: &str,
    lease_ms: i64,
) -> anyhow::Result<PlanRun> {
    let job_id = JobId::new_v7();
    let now = ot_api::domain::UnixMillis::now().0;
    let lease = (job_status == "RUNNING").then_some(now + lease_ms);
    let mut conn = store.pool().acquire().await?;
    sqlx::query(
        "INSERT INTO jobs (id, kind, payload, status, lease_expires_at, run_after, created_at,
                           updated_at)
         VALUES (?1, 'plan_run', '{}', ?2, ?3, ?4, ?4, ?4)",
    )
    .bind(job_id.to_string())
    .bind(job_status)
    .bind(lease)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(store
        .create_run_in(
            &mut conn,
            NewRun {
                id: RunId::new_v7(),
                plan_id,
                driver: "stub".to_owned(),
                model: None,
                branch: None,
                status: RunStatus::InProgress,
                job_id: Some(job_id),
                loop_id: None,
            },
        )
        .await?)
}

async fn set_heartbeat(store: &Store, run: RunId, at_ms: i64) -> anyhow::Result<()> {
    sqlx::query("UPDATE plan_runs SET last_heartbeat_at = ?2 WHERE id = ?1")
        .bind(run.to_string())
        .bind(at_ms)
        .execute(store.pool())
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_run_whose_job_failed_or_completed_goes_stale_but_a_live_job_is_left_alone()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = plan(&store).await?;
    let failed = job_run(&store, plan.id, "FAILED", 0).await?;
    let completed = job_run(&store, plan.id, "COMPLETED", 0).await?;
    let queued = job_run(&store, plan.id, "QUEUED", 0).await?;
    let live = job_run(&store, plan.id, "RUNNING", 60_000).await?;
    let expired = job_run(&store, plan.id, "RUNNING", -60_000).await?;

    let swept = store.sweep_stale_runs(TIMEOUT).await?;
    let mut ids: Vec<_> = swept.iter().map(|r| r.id).collect();
    ids.sort();
    let mut expect = vec![failed.id, completed.id];
    expect.sort();
    assert_eq!(ids, expect);
    for run in &swept {
        assert_eq!(run.status, RunStatus::Stale);
        assert!(run.settled_at.is_some());
        let reason = run.settled_reason.as_deref().unwrap_or_default();
        assert!(reason.contains("job"), "{reason}");
    }
    for untouched in [queued.id, live.id, expired.id] {
        let run = store.get_run(untouched).await?.expect("run");
        assert_eq!(run.status, RunStatus::InProgress, "{run:?}");
    }
    // Settled for good: a second sweep finds nothing and the settle stays STALE.
    assert!(store.sweep_stale_runs(TIMEOUT).await?.is_empty());
    let again = store
        .settle_run(failed.id, RunStatus::Completed, None, None, None, None)
        .await?;
    assert_eq!(again.status, RunStatus::Stale);
    Ok(())
}

#[tokio::test]
async fn an_interactive_run_goes_stale_only_after_its_heartbeat_timeout() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = plan(&store).await?;
    let fresh = store
        .register_run(plan.id, "claude".into(), "m".to_owned(), "b".to_owned())
        .await?;
    let silent = store
        .register_run(plan.id, "claude".into(), "m".to_owned(), "b".to_owned())
        .await?;
    let now = ot_api::domain::UnixMillis::now().0;
    set_heartbeat(&store, silent.id, now - 120_000).await?;
    // A job-backed run with an old heartbeat is the job's business, not the sweep's.
    let backed = job_run(&store, plan.id, "RUNNING", 60_000).await?;
    set_heartbeat(&store, backed.id, now - 120_000).await?;

    let swept = store.sweep_stale_runs(TIMEOUT).await?;
    assert_eq!(swept.iter().map(|r| r.id).collect::<Vec<_>>(), [silent.id]);
    assert_eq!(swept[0].status, RunStatus::Stale);
    assert!(
        swept[0]
            .settled_reason
            .as_deref()
            .is_some_and(|r| r.contains("heartbeat"))
    );
    assert_eq!(
        store.get_run(fresh.id).await?.map(|r| r.status),
        Some(RunStatus::InProgress)
    );
    assert_eq!(
        store.get_run(backed.id).await?.map(|r| r.status),
        Some(RunStatus::InProgress)
    );

    // A heartbeat revives nothing once settled, and keeps a live run live.
    store.heartbeat_run(silent.id).await?;
    assert_eq!(
        store.get_run(silent.id).await?.map(|r| r.status),
        Some(RunStatus::Stale)
    );
    assert!(
        store
            .sweep_stale_runs(Duration::from_millis(0))
            .await?
            .iter()
            .all(|r| r.id != silent.id)
    );
    Ok(())
}

#[tokio::test]
async fn settled_runs_are_never_swept() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = plan(&store).await?;
    let done = job_run(&store, plan.id, "COMPLETED", 0).await?;
    store
        .settle_run(done.id, RunStatus::Completed, None, None, None, None)
        .await?;
    let interactive = store
        .register_run(plan.id, "claude".into(), "m".to_owned(), "b".to_owned())
        .await?;
    store
        .settle_run(
            interactive.id,
            RunStatus::Failed,
            None,
            None,
            None,
            Some("x"),
        )
        .await?;
    assert!(
        store
            .sweep_stale_runs(Duration::from_millis(0))
            .await?
            .is_empty()
    );
    assert_eq!(
        store.get_run(done.id).await?.map(|r| r.status),
        Some(RunStatus::Completed)
    );
    Ok(())
}

async fn chain(store: &Store, plan: &Plan) -> anyhow::Result<Vec<Task>> {
    // a <- b <- c: c is a child of b, b a child of a.
    let a = store.create_task(NewTask::new(plan.id, "a")).await?;
    let b = store
        .create_task(NewTask {
            parent_task_id: Some(a.id),
            ..NewTask::new(plan.id, "b")
        })
        .await?;
    let c = store
        .create_task(NewTask {
            parent_task_id: Some(b.id),
            ..NewTask::new(plan.id, "c")
        })
        .await?;
    Ok(vec![a, b, c])
}

fn parent(id: ot_api::domain::TaskId) -> TaskPatch {
    TaskPatch {
        parent_task_id: Patch::Set(id),
        ..TaskPatch::default()
    }
}

#[tokio::test]
async fn a_parent_that_would_close_a_cycle_of_any_length_is_rejected() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = plan(&store).await?;
    let t = chain(&store, &plan).await?;

    // Two-step and three-step loops.
    for (task, new_parent) in [(t[0].id, t[1].id), (t[0].id, t[2].id), (t[1].id, t[2].id)] {
        let result = store.update_task(task, parent(new_parent)).await;
        assert!(matches!(result, Err(StoreError::Invalid(_))), "{result:?}");
    }
    let own = store.update_task(t[0].id, parent(t[0].id)).await;
    assert!(matches!(own, Err(StoreError::Invalid(_))), "{own:?}");
    assert_eq!(
        store.get_task(t[0].id).await?.expect("a").parent_task_id,
        None
    );

    // Legal moves still work: re-parenting down a branch and clearing a parent.
    let moved = store.update_task(t[2].id, parent(t[0].id)).await?;
    assert_eq!(moved.parent_task_id, Some(t[0].id));
    let moved = store.update_task(t[1].id, parent(t[2].id)).await?;
    assert_eq!(moved.parent_task_id, Some(t[2].id));
    let cleared = store
        .update_task(
            t[1].id,
            TaskPatch {
                parent_task_id: Patch::Clear,
                ..TaskPatch::default()
            },
        )
        .await?;
    assert_eq!(cleared.parent_task_id, None);
    Ok(())
}

#[tokio::test]
async fn messages_list_oldest_first_without_delivering() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = plan(&store).await?;
    let other = self::plan(&store).await?;
    for (kind, body) in [
        (MessageKind::Queue, "one"),
        (MessageKind::Steer, "two"),
        (MessageKind::Queue, "three"),
    ] {
        store.post_message(plan.id, kind, body).await?;
    }
    store
        .post_message(other.id, MessageKind::Steer, "x")
        .await?;

    let bodies = |msgs: &[ot_api::domain::PlanMessage]| -> Vec<String> {
        msgs.iter().map(|m| m.body.clone()).collect()
    };
    let all = store.list_messages(plan.id, None).await?;
    assert_eq!(bodies(&all), ["one", "two", "three"]);
    // Listing delivers nothing: a claim still gets all three.
    let claimed = store.claim_messages(plan.id, None, None).await?;
    assert_eq!(claimed.len(), 3);

    store
        .post_message(plan.id, MessageKind::Queue, "four")
        .await?;
    let pending = store
        .list_messages(plan.id, Some(MessageStatus::Pending))
        .await?;
    assert_eq!(bodies(&pending), ["four"]);
    let delivered = store
        .list_messages(plan.id, Some(MessageStatus::Delivered))
        .await?;
    assert_eq!(bodies(&delivered), ["one", "two", "three"]);
    assert!(delivered.iter().all(|m| m.delivered_at.is_some()));
    assert_eq!(store.list_messages(plan.id, None).await?.len(), 4);
    assert!(
        store
            .list_messages(PlanId::new_v7(), None)
            .await?
            .is_empty()
    );
    Ok(())
}
