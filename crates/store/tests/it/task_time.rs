//! The length-estimate inputs: the median wall time per task and the unresolved task counts.

use ot_api::domain::{
    NewPlan, NewRepository, NewTask, Plan, PlanId, RepositoryId, RunId, TaskId, TaskPatch,
    WorkStatus,
};
use ot_store::{MIN_TASK_TIME_RUNS, Store};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn repository(store: &Store, name: &str) -> anyhow::Result<RepositoryId> {
    Ok(store
        .register_repository(NewRepository {
            name: name.to_owned(),
            ..NewRepository::default()
        })
        .await?
        .id)
}

async fn plan(store: &Store, repository: RepositoryId) -> anyhow::Result<Plan> {
    Ok(store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            repository_id: Some(repository.to_string()),
            ..NewPlan::default()
        })
        .await?)
}

async fn task(
    store: &Store,
    plan_id: PlanId,
    status: Option<WorkStatus>,
) -> anyhow::Result<TaskId> {
    let created = store.create_task(NewTask::new(plan_id, "t")).await?;
    if let Some(status) = status {
        store
            .update_task(
                created.id,
                TaskPatch {
                    status: Some(status),
                    ..TaskPatch::default()
                },
            )
            .await?;
    }
    Ok(created.id)
}

/// A COMPLETED run of `ms` that committed for `tasks` fresh tasks, settled at `settled`.
async fn run(
    store: &Store,
    repository: RepositoryId,
    ms: i64,
    tasks: usize,
    settled: i64,
) -> anyhow::Result<()> {
    let plan = plan(store, repository).await?;
    let run_id = RunId::new_v7().to_string();
    sqlx::query(
        "INSERT INTO plan_runs (id, plan_id, driver, status, created_at, updated_at, settled_at)
         VALUES (?1, ?2, 'stub', 'COMPLETED', ?3, ?4, ?4)",
    )
    .bind(&run_id)
    .bind(plan.id.to_string())
    .bind(settled - ms)
    .bind(settled)
    .execute(store.pool())
    .await?;
    for n in 0..tasks {
        let task_id = task(store, plan.id, Some(WorkStatus::Completed)).await?;
        sqlx::query(
            "INSERT INTO task_commits (id, plan_id, task_id, run_id, repository_id, sha, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .bind(RunId::new_v7().to_string())
        .bind(plan.id.to_string())
        .bind(task_id.to_string())
        .bind(&run_id)
        .bind(repository.to_string())
        .bind(format!("{n:040}"))
        .bind(settled)
        .execute(store.pool())
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn the_median_is_taken_over_per_task_times() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "a").await?;
    // Per task: 1000, 4000, 2000, 9000, 3000 → median 3000.
    for (i, (ms, tasks)) in [(2000, 2), (8000, 2), (2000, 1), (9000, 1), (12000, 4)]
        .into_iter()
        .enumerate()
    {
        run(&store, repo, ms, tasks, 1_000_000 + i as i64).await?;
    }
    assert_eq!(store.median_task_ms(repo).await?, Some(3000));
    Ok(())
}

#[tokio::test]
async fn below_the_minimum_sample_there_is_no_median() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "a").await?;
    for i in 0..MIN_TASK_TIME_RUNS - 1 {
        run(&store, repo, 5000, 1, 1_000_000 + i as i64).await?;
    }
    assert_eq!(store.median_task_ms(repo).await?, None);
    run(&store, repo, 5000, 1, 2_000_000).await?;
    assert_eq!(store.median_task_ms(repo).await?, Some(5000));
    Ok(())
}

#[tokio::test]
async fn another_repositorys_runs_are_ignored() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mine = repository(&store, "mine").await?;
    let other = repository(&store, "other").await?;
    for i in 0..5 {
        run(&store, other, 90_000, 1, 1_000_000 + i).await?;
    }
    run(&store, mine, 1000, 1, 3_000_000).await?;
    run(&store, mine, 1000, 1, 3_000_001).await?;
    assert_eq!(store.median_task_ms(mine).await?, None);
    run(&store, mine, 1000, 1, 3_000_002).await?;
    assert_eq!(store.median_task_ms(mine).await?, Some(1000));
    Ok(())
}

#[tokio::test]
async fn unresolved_counts_exclude_every_terminal_status() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "a").await?;
    let busy = plan(&store, repo).await?;
    let done = plan(&store, repo).await?;
    for status in [
        None,
        Some(WorkStatus::InProgress),
        Some(WorkStatus::Blocked),
        Some(WorkStatus::Completed),
        Some(WorkStatus::Canceled),
        Some(WorkStatus::Skipped),
        Some(WorkStatus::Promoted),
    ] {
        task(&store, busy.id, status).await?;
    }
    task(&store, done.id, Some(WorkStatus::Completed)).await?;
    let counts = store.unresolved_task_counts(&[busy.id, done.id]).await?;
    assert_eq!(counts[&busy.id], 3);
    assert_eq!(counts[&done.id], 0);
    assert!(store.unresolved_task_counts(&[]).await?.is_empty());
    Ok(())
}
