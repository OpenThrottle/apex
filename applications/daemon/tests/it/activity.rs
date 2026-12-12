//! The activity queries through a real `otd`: a window over live data, the date forms and their
//! refusals, and the last activity of a plan or task.

use crate::common::{Daemon, Timing, is_code, plan_with_tasks};
use ot_client::OtApiClient;
use ot_client::codes;
use ot_client::domain::{
    ArtifactKind, LastActivityKind, NewRepository, PlanId, RunStatus, TaskId, TaskPatch,
    UnixMillis, WorkStatus,
};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const DAY: i64 = 86_400_000;

#[tokio::test]
async fn what_was_just_done_shows_in_the_last_day_and_not_in_a_past_one() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 2).await?;

    let repo = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            remote_url: Some("https://github.com/openthrottle/apex".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    client
        .session_begin_task(plan.id, tasks[0].id, Some("opus".to_owned()))
        .await?;
    client
        .output_append(plan.id, "narration".to_owned(), Some(tasks[0].id), Some(1))
        .await?;
    client
        .task_update(tasks[1].id, TaskPatch::status(WorkStatus::Completed))
        .await?;
    client
        .ledger_record_artifact(
            plan.id,
            Some(tasks[0].id),
            ArtifactKind::GitCommit,
            repo.id,
            Some(SHA.to_owned()),
            None,
            None,
        )
        .await?;
    let run = client
        .run_register(plan.id, None, None, Some("claude".to_owned()))
        .await?;
    client
        .run_settle(run.id, RunStatus::Completed, None, None, None)
        .await?;

    let activity = client.activity_by_date(None, Some(1), None, None).await?;
    assert!(!activity.has_next);
    assert_eq!(activity.commits.len(), 1);
    assert_eq!(activity.commits[0].repo, "openthrottle/apex");
    assert_eq!(activity.commits[0].task_id, Some(tasks[0].id));
    assert_eq!(activity.output_chunks.len(), 1);
    assert_eq!(activity.output_chunks[0].content, "narration");
    assert_eq!(activity.sessions.len(), 1);
    assert_eq!(activity.runs.len(), 1);
    let done = activity
        .tasks_updated
        .iter()
        .find(|task| task.id == tasks[1].id)
        .map(|task| task.status);
    assert_eq!(done, Some(WorkStatus::Completed));
    assert!(activity.plans_updated.iter().any(|p| p.id == plan.id));
    let counted = activity.commits.len()
        + activity.output_chunks.len()
        + activity.tasks_updated.len()
        + activity.plans_updated.len()
        + activity.sessions.len()
        + activity.runs.len();
    assert_eq!(i64::try_from(counted)?, activity.total_count);

    // The same window by range, and a one-row page of it.
    let now = UnixMillis::now();
    let ranged = client
        .activity_by_range(now.plus_millis(-DAY), now.plus_millis(DAY), None, None)
        .await?;
    assert_eq!(ranged.total_count, activity.total_count);
    let page = client
        .activity_by_range(now.plus_millis(-DAY), now.plus_millis(DAY), Some(1), None)
        .await?;
    assert!(page.has_next);
    assert_eq!(page.total_count, activity.total_count);

    // A day long ago, and a window that ends before it starts.
    let ancient = client
        .activity_by_date(Some("2001-02-03".to_owned()), None, None, None)
        .await?;
    assert_eq!(ancient.total_count, 0);
    let backwards = client
        .activity_by_range(UnixMillis(10), UnixMillis(5), None, None)
        .await;
    assert!(is_code(&backwards, codes::INVALID), "{backwards:?}");
    Ok(())
}

#[tokio::test]
async fn the_date_arguments_are_checked() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    for (date, days_back) in [
        (None, None),
        (Some("2026-01-01"), Some(3)),
        (Some("2026-02-30"), None),
        (Some("last tuesday"), None),
    ] {
        let result = client
            .activity_by_date(date.map(str::to_owned), days_back, None, None)
            .await;
        assert!(
            is_code(&result, codes::INVALID),
            "{date:?} {days_back:?}: {result:?}"
        );
    }
    // daysBack is clamped, not refused.
    assert_eq!(
        client
            .activity_by_date(None, Some(100_000), None, None)
            .await?
            .total_count,
        0
    );
    Ok(())
}

#[tokio::test]
async fn the_last_activity_of_a_plan_and_of_a_task() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 2).await?;

    // A fresh plan's newest thing is one of its task rows.
    let fresh = client.activity_last(plan.id, None).await?;
    assert_eq!(
        fresh.map(|last| last.kind),
        Some(LastActivityKind::TaskUpdate)
    );

    client
        .output_append(plan.id, "latest words".to_owned(), Some(tasks[0].id), None)
        .await?;
    let last = client
        .activity_last(plan.id, Some(tasks[0].id))
        .await?
        .ok_or_else(|| anyhow::anyhow!("no activity"))?;
    assert_eq!(last.kind, LastActivityKind::OutputChunk);
    assert_eq!(last.task_id, Some(tasks[0].id));
    assert_eq!(last.summary, "Plan output: latest words");

    assert_eq!(client.activity_last(PlanId::new_v7(), None).await?, None);
    assert_eq!(
        client
            .activity_last(plan.id, Some(TaskId::new_v7()))
            .await?,
        None
    );
    Ok(())
}
