//! Activity queries against a real SQLite file: what each window holds, how it pages, and the
//! last thing that happened on a plan or task.

use ot_api::domain::{
    ArtifactKind, LastActivityKind, NewArtifact, NewPlan, NewRepository, NewTask, PlanId,
    Repository, RunStatus, Task, TaskId, TaskPatch, UnixMillis, WorkStatus,
};
use ot_store::Store;

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const SHA_B: &str = "89abcdef0123456789abcdef0123456789abcdef";
const DAY: i64 = 86_400_000;
/// 2026-11-30T00:00:00Z.
const D0: i64 = 1_795_996_800_000;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn plan(store: &Store, title: &str) -> anyhow::Result<PlanId> {
    Ok(store
        .create_plan(NewPlan {
            title: title.to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        })
        .await?
        .id)
}

async fn task(store: &Store, plan_id: PlanId, title: &str) -> anyhow::Result<Task> {
    Ok(store.create_task(NewTask::new(plan_id, title)).await?)
}

async fn repository(store: &Store, remote: &str) -> anyhow::Result<Repository> {
    Ok(store
        .register_repository(NewRepository {
            name: "apex".to_owned(),
            remote_url: Some(remote.to_owned()),
            ..NewRepository::default()
        })
        .await?)
}

fn commit(plan_id: PlanId, task_id: Option<TaskId>, repo: &Repository, sha: &str) -> NewArtifact {
    NewArtifact {
        plan_id,
        task_id,
        run_id: None,
        kind: ArtifactKind::GitCommit,
        repository_id: repo.id,
        sha: Some(sha.to_owned()),
        pr_number: None,
        path: None,
    }
}

/// Move every row's time to `at`, so a window can tell rows apart.
async fn stamp(store: &Store, sql: &'static str, at: i64, id: &str) -> anyhow::Result<()> {
    sqlx::query(sql)
        .bind(at)
        .bind(id)
        .execute(store.pool())
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_window_holds_every_kind_newest_first_and_only_its_own() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "git@github.com:openthrottle/apex.git").await?;
    let plan_id = plan(&store, "Rebuild").await?;
    let first = task(&store, plan_id, "First").await?;
    let second = task(&store, plan_id, "Second").await?;
    store
        .update_task(second.id, TaskPatch::status(WorkStatus::Completed))
        .await?;

    // A commit with a plan subject and a task subject is attributed to the task.
    let artifact = store
        .record_artifact(commit(plan_id, None, &repo, SHA))
        .await?;
    store
        .record_artifact(commit(plan_id, Some(first.id), &repo, SHA))
        .await?;
    store
        .record_artifact(commit(plan_id, None, &repo, SHA_B))
        .await?;
    let chunk = store
        .append_output(plan_id, Some(first.id), Some(2), "did the thing")
        .await?;
    let session = store
        .begin_task_session(plan_id, first.id, Some("opus"))
        .await?;
    let run = store
        .register_run(plan_id, "claude".to_owned(), "opus".to_owned(), None)
        .await?;
    store
        .settle_run(run.id, RunStatus::Completed, None, None, None, None)
        .await?;

    // Put everything on D0 + 10h, except the second task (the day before) and one commit (after).
    let noon = D0 + 10 * 3_600_000;
    stamp(
        &store,
        "UPDATE plans SET updated_at = ?1 WHERE id = ?2",
        noon,
        &plan_id.to_string(),
    )
    .await?;
    stamp(
        &store,
        "UPDATE tasks SET updated_at = ?1 WHERE id = ?2",
        noon + 1,
        &first.id.to_string(),
    )
    .await?;
    stamp(
        &store,
        "UPDATE tasks SET updated_at = ?1 WHERE id = ?2",
        D0 - DAY + 5,
        &second.id.to_string(),
    )
    .await?;
    stamp(
        &store,
        "UPDATE work_artifacts SET created_at = ?1 WHERE id = ?2",
        noon + 2,
        &artifact.id.to_string(),
    )
    .await?;
    stamp(
        &store,
        "UPDATE work_artifacts SET created_at = ?1 WHERE sha = ?2",
        D0 + DAY + 1,
        SHA_B,
    )
    .await?;
    stamp(
        &store,
        "UPDATE plan_output SET created_at = ?1 WHERE id = ?2",
        noon + 3,
        &chunk.id.to_string(),
    )
    .await?;
    stamp(
        &store,
        "UPDATE work_sessions SET started_at = ?1, ended_at = NULL WHERE id = ?2",
        noon + 4,
        &session.id.to_string(),
    )
    .await?;
    stamp(
        &store,
        "UPDATE plan_runs SET created_at = ?1, settled_at = ?1 + 5 WHERE id = ?2",
        noon + 5,
        &run.id.to_string(),
    )
    .await?;

    let day = store
        .activity_between(UnixMillis(D0), UnixMillis(D0 + DAY), None, None)
        .await?;
    assert_eq!(day.total_count, 6);
    assert!(!day.has_next);

    assert_eq!(day.commits.len(), 1, "the next day's commit is outside");
    let c = &day.commits[0];
    assert_eq!(
        (c.task_id, c.task_title.as_deref(), c.sha.as_str()),
        (Some(first.id), Some("First"), SHA),
        "attributed to the task subject"
    );
    assert_eq!(
        (c.plan_title.as_str(), c.repo.as_str(), c.message.as_deref()),
        ("Rebuild", "openthrottle/apex", None)
    );
    assert_eq!(c.created_at, UnixMillis(noon + 2));

    assert_eq!(day.output_chunks.len(), 1);
    let o = &day.output_chunks[0];
    assert_eq!(
        (
            o.content.as_str(),
            o.iteration,
            o.task_id,
            o.plan_title.as_str()
        ),
        ("did the thing", Some(2), Some(first.id), "Rebuild")
    );

    let updated: Vec<_> = day.tasks_updated.iter().map(|t| t.id).collect();
    assert_eq!(
        updated,
        [first.id],
        "the completed task changed the day before"
    );
    assert_eq!(day.plans_updated.len(), 1);
    assert_eq!(day.plans_updated[0].id, plan_id);
    assert_eq!(day.sessions.len(), 1);
    assert_eq!(day.sessions[0].model.as_deref(), Some("opus"));
    assert_eq!(day.sessions[0].task_title, "First");
    assert_eq!(day.runs.len(), 1);
    assert_eq!(day.runs[0].status, RunStatus::Completed);

    // The day before holds the completed task, and nothing the window above holds.
    let before = store
        .activity_between(UnixMillis(D0 - DAY), UnixMillis(D0), None, None)
        .await?;
    assert_eq!(before.total_count, 1);
    assert_eq!(before.tasks_updated[0].id, second.id);
    assert_eq!(before.tasks_updated[0].status, WorkStatus::Completed);

    // An empty window is empty, and the end is exclusive.
    let none = store
        .activity_between(
            UnixMillis(D0 + 2 * DAY),
            UnixMillis(D0 + 3 * DAY),
            None,
            None,
        )
        .await?;
    assert_eq!((none.total_count, none.has_next), (0, false));
    let end_excluded = store
        .activity_between(UnixMillis(D0), UnixMillis(noon + 1), None, None)
        .await?;
    assert!(end_excluded.tasks_updated.is_empty());
    assert_eq!(end_excluded.plans_updated.len(), 1);
    Ok(())
}

#[tokio::test]
async fn pages_cut_all_kinds_together_newest_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan_id = plan(&store, "Paged").await?;
    let mut ids = Vec::new();
    for n in 0..5 {
        let chunk = store
            .append_output(plan_id, None, None, &format!("chunk {n}"))
            .await?;
        stamp(
            &store,
            "UPDATE plan_output SET created_at = ?1 WHERE id = ?2",
            D0 + 1000 * (n + 1),
            &chunk.id.to_string(),
        )
        .await?;
        ids.push(chunk.id);
    }
    // The plan itself, older than every chunk.
    stamp(
        &store,
        "UPDATE plans SET updated_at = ?1 WHERE id = ?2",
        D0 + 1,
        &plan_id.to_string(),
    )
    .await?;
    let window = (UnixMillis(D0), UnixMillis(D0 + DAY));

    let page = store
        .activity_between(window.0, window.1, Some(2), None)
        .await?;
    assert_eq!(page.total_count, 6);
    assert!(page.has_next);
    assert_eq!(
        page.output_chunks.iter().map(|c| c.id).collect::<Vec<_>>(),
        [ids[4], ids[3]]
    );
    assert!(page.plans_updated.is_empty());

    let rest = store
        .activity_between(window.0, window.1, Some(2), Some(4))
        .await?;
    assert!(!rest.has_next);
    assert_eq!(
        rest.output_chunks.iter().map(|c| c.id).collect::<Vec<_>>(),
        [ids[0]]
    );
    assert_eq!(rest.plans_updated.len(), 1);

    let past = store
        .activity_between(window.0, window.1, Some(2), Some(50))
        .await?;
    assert_eq!((past.total_count, past.has_next), (6, false));
    assert!(past.output_chunks.is_empty());
    // A limit past the page maximum, or below one, is clamped.
    let clamped = store
        .activity_between(window.0, window.1, Some(0), None)
        .await?;
    assert_eq!(clamped.output_chunks.len(), 1);
    let all = store
        .activity_between(window.0, window.1, Some(10_000), None)
        .await?;
    assert_eq!(all.output_chunks.len(), 5);
    Ok(())
}

#[tokio::test]
async fn the_last_activity_is_the_newest_of_commit_output_and_task() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "https://github.com/openthrottle/apex").await?;
    let plan_id = plan(&store, "Last").await?;
    let a = task(&store, plan_id, "A").await?;
    let b = task(&store, plan_id, "B").await?;

    assert_eq!(store.last_activity(PlanId::new_v7(), None).await?, None);

    let artifact = store
        .record_artifact(commit(plan_id, Some(a.id), &repo, SHA))
        .await?;
    let chunk = store
        .append_output(plan_id, Some(b.id), Some(1), &"x".repeat(200))
        .await?;
    stamp(
        &store,
        "UPDATE tasks SET updated_at = ?1 WHERE id = ?2",
        100,
        &a.id.to_string(),
    )
    .await?;
    stamp(
        &store,
        "UPDATE tasks SET updated_at = ?1 WHERE id = ?2",
        200,
        &b.id.to_string(),
    )
    .await?;
    stamp(
        &store,
        "UPDATE work_artifacts SET created_at = ?1 WHERE id = ?2",
        300,
        &artifact.id.to_string(),
    )
    .await?;
    stamp(
        &store,
        "UPDATE plan_output SET created_at = ?1 WHERE id = ?2",
        250,
        &chunk.id.to_string(),
    )
    .await?;

    // Plan level: the commit (on task A) is newest.
    let last = store.last_activity(plan_id, None).await?;
    let last = last.ok_or_else(|| anyhow::anyhow!("no activity"))?;
    assert_eq!(
        (last.kind, last.at),
        (LastActivityKind::Commit, UnixMillis(300))
    );
    assert_eq!(last.task_id, None);
    let found = last.commit.ok_or_else(|| anyhow::anyhow!("no commit"))?;
    assert_eq!(
        (found.repo.as_str(), found.sha.as_str()),
        ("openthrottle/apex", SHA)
    );
    assert_eq!(
        last.summary,
        format!("Commit: {SHA} (openthrottle/apex@0123456)")
    );
    assert!(last.output_chunk.is_none() && last.task_update.is_none());

    // Task B: no commit; its output chunk (250) beats its update (200).
    let last = store
        .last_activity(plan_id, Some(b.id))
        .await?
        .ok_or_else(|| anyhow::anyhow!("no activity"))?;
    assert_eq!(last.kind, LastActivityKind::OutputChunk);
    assert_eq!(last.task_id, Some(b.id));
    let out = last
        .output_chunk
        .ok_or_else(|| anyhow::anyhow!("no chunk"))?;
    assert_eq!(
        (out.iteration, out.task_id, out.content.len()),
        (Some(1), Some(b.id), 200)
    );
    assert_eq!(last.summary, format!("Plan output: {}…", "x".repeat(120)));

    // Task A: the commit (300) is newest.
    let last = store
        .last_activity(plan_id, Some(a.id))
        .await?
        .ok_or_else(|| anyhow::anyhow!("no activity"))?;
    assert_eq!(last.kind, LastActivityKind::Commit);

    // A task update newer than the rest wins, and a tie goes to the task update.
    stamp(
        &store,
        "UPDATE tasks SET updated_at = ?1 WHERE id = ?2",
        300,
        &b.id.to_string(),
    )
    .await?;
    let last = store
        .last_activity(plan_id, None)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no activity"))?;
    assert_eq!(last.kind, LastActivityKind::TaskUpdate);
    let update = last
        .task_update
        .ok_or_else(|| anyhow::anyhow!("no update"))?;
    assert_eq!((update.task_id, update.task_title.as_str()), (b.id, "B"));
    assert_eq!(last.summary, "Task \"B\" updated to status PENDING");

    // A task of another plan is not this plan's activity.
    let other = plan(&store, "Other").await?;
    assert_eq!(store.last_activity(other, Some(a.id)).await?, None);
    Ok(())
}
