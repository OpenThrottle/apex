//! `Store::resolve_ids`: plans and tasks found by a full or partial id.

use std::time::Duration;

use ot_api::IdMatch;
use ot_api::domain::{IdQuery, IdRange, NewPlan, NewTask, PlanId, PlanPatch, TaskId, WorkStatus};
use ot_store::Store;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn plan(store: &Store, id: &str, title: &str) -> anyhow::Result<PlanId> {
    let plan = store
        .create_plan(NewPlan {
            id: Some(id.parse()?),
            title: title.to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    Ok(plan.id)
}

async fn task(store: &Store, plan_id: PlanId, id: &str, title: &str) -> anyhow::Result<TaskId> {
    let task = store
        .create_task(NewTask {
            id: Some(id.parse()?),
            ..NewTask::new(plan_id, title)
        })
        .await?;
    Ok(task.id)
}

async fn resolve(store: &Store, text: &str, limit: u32) -> anyhow::Result<Vec<IdMatch>> {
    let query = IdQuery::parse(text).ok_or_else(|| anyhow::anyhow!("not an id: {text}"))?;
    Ok(store.resolve_ids(&query, limit).await?)
}

fn titles(matches: &[IdMatch]) -> Vec<&str> {
    matches
        .iter()
        .map(|m| match m {
            IdMatch::Plan { title, .. } | IdMatch::Task { title, .. } => title.as_str(),
        })
        .collect()
}

const PLAN_A: &str = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8";
const TASK_A: &str = "01a2300c-10aa-7bcd-8e12-34567890abcd";

#[tokio::test]
async fn a_full_id_matches_exactly_with_or_without_dashes() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let id = plan(&store, PLAN_A, "alpha").await?;
    plan(&store, "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d9", "near miss").await?;

    for text in [
        PLAN_A.to_owned(),
        PLAN_A.replace('-', ""),
        PLAN_A.to_uppercase(),
        format!("Plan-Id: {PLAN_A}"),
    ] {
        let found = resolve(&store, &text, 8).await?;
        assert_eq!(
            found,
            vec![IdMatch::Plan {
                id,
                title: "alpha".to_owned(),
                status: WorkStatus::Pending,
                matched: IdRange { start: 0, end: 36 },
            }],
            "{text}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_full_task_id_finds_the_task_with_its_plan_title() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan_id = plan(&store, PLAN_A, "the plan").await?;
    let task_id = task(&store, plan_id, TASK_A, "the task").await?;

    let found = resolve(&store, TASK_A, 8).await?;
    assert_eq!(
        found,
        vec![IdMatch::Task {
            id: task_id,
            plan_id,
            plan_title: "the plan".to_owned(),
            title: "the task".to_owned(),
            status: WorkStatus::Pending,
            matched: IdRange { start: 0, end: 36 },
        }]
    );
    Ok(())
}

#[tokio::test]
async fn prefix_mid_id_and_suffix_fragments_match_with_their_ranges() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    plan(&store, PLAN_A, "alpha").await?;

    assert_eq!(
        range(&store, "9be2c0").await?,
        Some(IdRange { start: 0, end: 6 })
    );
    // Mid-id, across a hyphen: hex 9..16 is hyphenated 10..18.
    assert_eq!(
        range(&store, "7d74ba8").await?,
        Some(IdRange { start: 10, end: 18 })
    );
    assert_eq!(
        range(&store, "27d7").await?,
        Some(IdRange { start: 9, end: 13 })
    );
    assert_eq!(
        range(&store, "16d8").await?,
        Some(IdRange { start: 32, end: 36 })
    );
    assert_eq!(range(&store, "ffff").await?, None);
    Ok(())
}

async fn range(store: &Store, text: &str) -> anyhow::Result<Option<IdRange>> {
    Ok(match resolve(store, text, 8).await?.as_slice() {
        [IdMatch::Plan { matched, .. }] => Some(*matched),
        _ => None,
    })
}

#[tokio::test]
async fn plans_come_before_tasks_and_each_is_newest_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    // Every id contains "abcd".
    let old_plan = plan(&store, "00000000-0000-7000-8000-00000000abcd", "old plan").await?;
    let new_plan = plan(&store, "00000000-0000-7000-8000-0000abcd0000", "new plan").await?;
    let parent = plan(&store, "11111111-1111-7111-8111-111111111111", "parent").await?;
    task(
        &store,
        parent,
        "22222222-2222-7222-8222-abcd22222222",
        "old task",
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(5)).await;
    task(
        &store,
        parent,
        "33333333-3333-7333-8333-abcd33333333",
        "new task",
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(5)).await;
    // Touching the old plan makes it the newest.
    store
        .update_plan(
            old_plan,
            PlanPatch {
                status: Some(WorkStatus::InProgress),
                ..PlanPatch::default()
            },
        )
        .await?;
    let _ = new_plan;

    let found = resolve(&store, "abcd", 8).await?;
    assert_eq!(
        titles(&found),
        vec!["old plan", "new plan", "new task", "old task"]
    );
    Ok(())
}

#[tokio::test]
async fn the_limit_caps_plans_and_tasks_together() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let parent = plan(&store, "11111111-1111-7111-8111-111111111111", "parent").await?;
    for index in 0..3 {
        plan(
            &store,
            &format!("00000000-0000-7000-8000-00000000abc{index}"),
            "p",
        )
        .await?;
        task(
            &store,
            parent,
            &format!("22222222-2222-7222-8222-00000000abc{index}"),
            "t",
        )
        .await?;
    }

    assert!(
        resolve(&store, "abc", 8).await.is_err(),
        "3 chars is not an id"
    );
    assert_eq!(resolve(&store, "0abc", 8).await?.len(), 6);
    assert_eq!(resolve(&store, "0abc", 4).await?.len(), 4);
    let two = resolve(&store, "0abc", 2).await?;
    assert!(two.iter().all(|m| matches!(m, IdMatch::Plan { .. })));
    // Plans fill the cap first; tasks only get what is left.
    let five = resolve(&store, "0abc", 5).await?;
    assert_eq!(
        five.iter()
            .filter(|m| matches!(m, IdMatch::Task { .. }))
            .count(),
        2
    );
    Ok(())
}
