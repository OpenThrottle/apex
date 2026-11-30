//! The `search_dirty` marks the triggers write, and the text the index is built from.

use ot_api::domain::{
    NewNote, NewPlan, NewTask, NotePatch, Patch, PlanId, PlanPatch, SearchSource, TaskPatch,
    WorkStatus,
};
use ot_store::Store;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

fn new_plan(title: &str) -> NewPlan {
    NewPlan {
        title: title.to_owned(),
        description: Some("the description".to_owned()),
        author: "visormatt".to_owned(),
        category: "spike".to_owned(),
        ..NewPlan::default()
    }
}

/// Take every mark, as an indexing pass that finished would, and say what they were.
async fn drain(store: &Store) -> anyhow::Result<Vec<(SearchSource, String)>> {
    let marks = store.search_dirty_batch(1_000).await?;
    for mark in &marks {
        store.clear_search_dirty(mark).await?;
    }
    let mut seen: Vec<_> = marks.into_iter().map(|m| (m.source, m.id)).collect();
    seen.sort();
    Ok(seen)
}

#[tokio::test]
async fn writes_to_indexed_text_mark_the_entity_and_other_writes_do_not() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("Plan")).await?;
    let task = store.create_task(NewTask::new(plan.id, "Task")).await?;
    let note = store
        .create_note(NewNote {
            content: "Note".to_owned(),
            tags: vec!["a".to_owned()],
            ..NewNote::default()
        })
        .await?;
    let mut expected = vec![
        (SearchSource::Plan, plan.id.to_string()),
        (SearchSource::Task, task.id.to_string()),
        (SearchSource::Note, note.id.to_string()),
    ];
    expected.sort();
    assert_eq!(
        drain(&store).await?,
        expected,
        "created entities are marked"
    );
    assert_eq!(store.search_dirty_count().await?, 0);

    // Status, order, assignee: not indexed, so not marked.
    store
        .update_task(
            task.id,
            TaskPatch {
                status: Some(WorkStatus::InProgress),
                sort_order: Some(5),
                ..TaskPatch::default()
            },
        )
        .await?;
    store
        .update_plan(
            plan.id,
            PlanPatch {
                status: Some(WorkStatus::InProgress),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(drain(&store).await?, []);

    // Title, summary, description are.
    store
        .update_task(
            task.id,
            TaskPatch {
                summary: Patch::Set("new summary".to_owned()),
                ..TaskPatch::default()
            },
        )
        .await?;
    assert_eq!(
        drain(&store).await?,
        [(SearchSource::Task, task.id.to_string())]
    );

    // A new plan title marks the plan and every task of it (their "Plan: <title>" line changed).
    store
        .update_plan(
            plan.id,
            PlanPatch {
                title: Some("Renamed".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    let mut both = vec![
        (SearchSource::Plan, plan.id.to_string()),
        (SearchSource::Task, task.id.to_string()),
    ];
    both.sort();
    assert_eq!(drain(&store).await?, both);

    // A note's tags are part of its text.
    store
        .update_note(
            note.id,
            NotePatch {
                tags: Some(vec!["b".to_owned()]),
                ..NotePatch::default()
            },
        )
        .await?;
    assert_eq!(
        drain(&store).await?,
        [(SearchSource::Note, note.id.to_string())]
    );
    Ok(())
}

#[tokio::test]
async fn deletes_mark_too_and_a_plan_takes_its_tasks_with_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("Plan")).await?;
    let kept = store.create_task(NewTask::new(plan.id, "One")).await?;
    let dropped = store.create_task(NewTask::new(plan.id, "Two")).await?;
    let note = store
        .create_note(NewNote {
            content: "Note".to_owned(),
            tags: vec!["a".to_owned(), "b".to_owned()],
            ..NewNote::default()
        })
        .await?;
    drain(&store).await?;

    store.delete_task(dropped.id).await?;
    assert_eq!(
        drain(&store).await?,
        [(SearchSource::Task, dropped.id.to_string())]
    );
    store.delete_note(note.id).await?;
    assert_eq!(
        drain(&store).await?,
        [(SearchSource::Note, note.id.to_string())],
        "the cascaded tags mark the same note once"
    );
    store.delete_plan(plan.id).await?;
    let mut gone = vec![
        (SearchSource::Plan, plan.id.to_string()),
        (SearchSource::Task, kept.id.to_string()),
    ];
    gone.sort();
    assert_eq!(drain(&store).await?, gone);
    assert!(
        store
            .search_text(SearchSource::Plan, &plan.id.to_string())
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn a_mark_renewed_while_indexing_survives_its_clear() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("Plan")).await?;
    let read = store.search_dirty_batch(10).await?;
    // Edited after the indexer read it, before it cleared it.
    store
        .update_plan(
            plan.id,
            PlanPatch {
                title: Some("Edited".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    store.clear_search_dirty(&read[0]).await?;
    assert_eq!(store.search_dirty_count().await?, 1, "the newer mark stays");
    Ok(())
}

#[tokio::test]
async fn an_entitys_text_is_what_the_index_needs() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("Plan title")).await?;
    store
        .update_plan(
            plan.id,
            PlanPatch {
                summary: Patch::Set("the summary".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    let task = store
        .create_task(NewTask {
            description: Some("task description".to_owned()),
            ..NewTask::new(plan.id, "Task title")
        })
        .await?;
    let note = store
        .create_note(NewNote {
            content: "\nFirst line\nsecond line".to_owned(),
            tags: vec!["zoo".to_owned(), "art".to_owned()],
            ..NewNote::default()
        })
        .await?;

    let text = store
        .search_text(SearchSource::Plan, &plan.id.to_string())
        .await?
        .ok_or_else(|| anyhow::anyhow!("no plan text"))?;
    assert_eq!(text.title, "Plan title");
    assert_eq!(text.body, "the summary\n\nthe description");
    assert_eq!(
        (text.plan_id.as_deref(), text.task_id.as_deref()),
        (Some(plan.id.to_string().as_str()), None)
    );

    let text = store
        .search_text(SearchSource::Task, &task.id.to_string())
        .await?
        .ok_or_else(|| anyhow::anyhow!("no task text"))?;
    assert_eq!(text.title, "Task title");
    assert_eq!(text.body, "task description\n\nPlan: Plan title");
    assert_eq!(text.task_id.as_deref(), Some(task.id.to_string().as_str()));

    let text = store
        .search_text(SearchSource::Note, &note.id.to_string())
        .await?
        .ok_or_else(|| anyhow::anyhow!("no note text"))?;
    assert_eq!(text.title, "First line");
    assert_eq!(text.body, "First line\nsecond line\n\nTags: art zoo");
    assert_eq!((text.plan_id, text.task_id), (None, None));

    let ids = store.search_entity_ids(SearchSource::Task).await?;
    assert_eq!(ids, [task.id.to_string()]);
    let _: PlanId = plan.id;
    Ok(())
}

#[tokio::test]
async fn a_search_wake_follows_a_text_write() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let wake = store.search_wake();
    let plan = store.create_plan(new_plan("Plan")).await?;
    tokio::time::timeout(std::time::Duration::from_secs(1), wake.notified()).await?;
    // A status change is not a text change: no wake-up is left over.
    store
        .update_plan(
            plan.id,
            PlanPatch {
                status: Some(WorkStatus::InProgress),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), wake.notified())
            .await
            .is_err()
    );
    Ok(())
}
