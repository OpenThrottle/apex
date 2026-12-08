//! `AppClient::resolve_ids` against the in-memory daemon: the demo source resolves ids the way
//! the real daemon does, through the same `IdQuery` rules.

use ot_app_core::client::AppClient;
use ot_app_core::memory::{Demo, MemoryDaemon};
use ot_client::IdMatch;

#[tokio::test]
async fn a_task_fragment_resolves_with_its_plan_title_and_range() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let plan_id = daemon.bench_plan_id();
    let plan = daemon
        .plan_get(plan_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no bench plan"))?;
    let tasks = daemon.task_list_by_plan(plan_id).await?;
    let task = tasks.first().ok_or_else(|| anyhow::anyhow!("no tasks"))?;

    let text = task.id.to_string();
    let tail = text[text.len() - 8..].to_owned();
    let found = daemon
        .resolve_ids(format!("Task-Id: {}", tail.to_uppercase()), None)
        .await?;
    let hit = found
        .iter()
        .find_map(|m| match m {
            IdMatch::Task {
                id,
                plan_id: pid,
                plan_title,
                matched,
                ..
            } if *id == task.id => Some((*pid, plan_title.clone(), *matched)),
            _ => None,
        })
        .ok_or_else(|| anyhow::anyhow!("task not found in {found:?}"))?;
    assert_eq!(hit.0, plan_id);
    assert_eq!(hit.1, plan.title);
    assert_eq!(
        &text[hit.2.start as usize..hit.2.end as usize],
        tail.as_str()
    );
    Ok(())
}

#[tokio::test]
async fn a_full_plan_id_matches_it_and_junk_matches_nothing() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    let plan_id = daemon.bench_plan_id();

    let found = daemon.resolve_ids(plan_id.to_string(), None).await?;
    assert!(matches!(
        found.as_slice(),
        [IdMatch::Plan { id, matched, .. }] if *id == plan_id && matched.end == 36
    ));
    assert!(
        daemon
            .resolve_ids("not an id".to_owned(), None)
            .await?
            .is_empty()
    );
    assert!(daemon.resolve_ids("abc".to_owned(), None).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_limit_applies_and_plans_come_first() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    // A single hex digit repeated is not an id, but "0" and "1" fragments of 4 chars match many.
    let found = daemon.resolve_ids("0000".to_owned(), Some(3)).await?;
    assert!(found.len() <= 3);
    let plans_done = found
        .iter()
        .skip_while(|m| matches!(m, IdMatch::Plan { .. }))
        .all(|m| matches!(m, IdMatch::Task { .. }));
    assert!(plans_done);
    Ok(())
}

#[tokio::test]
async fn an_unreachable_daemon_fails() -> anyhow::Result<()> {
    let daemon = MemoryDaemon::new(Demo::default());
    daemon.set_reachable(false);
    assert!(daemon.resolve_ids("abcd".to_owned(), None).await.is_err());
    Ok(())
}
